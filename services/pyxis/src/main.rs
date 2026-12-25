use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use pyxis::api::{self, AppState};
use pyxis::db::store::Store;
use pyxis::federation::control::FederationCommand;
use pyxis::federation::{Events, Federation, FederationConfig, Services};
use pyxis::instance_lock::InstanceLock;
use pyxis::origins::AllowedOrigins;
use pyxis::plugins::host::{HostPolicy, PluginHost};
use pyxis::rpc::dispatch::{RealtimeLibraryEvents, RealtimeSessionEvents};
use pyxis::settings::{default_state_dir, ProcessEnv, Settings};

#[derive(Parser, Debug)]
#[command(name = "pyxis", version, about = "Pyxis music service")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    /// Address to bind. Defaults to loopback; the tailnet edge is a separate process.
    #[arg(long, env = "PYXIS_HOST")]
    host: Option<IpAddr>,

    /// Port to bind.
    #[arg(long, env = "PYXIS_PORT")]
    port: Option<u16>,

    /// State directory. Defaults to $XDG_DATA_HOME/pyxis.
    #[arg(long, env = "PYXIS_STATE_DIR")]
    state_dir: Option<PathBuf>,

    /// Built web client root. Omit in API-only deployments and development with Vite.
    #[arg(long, env = "PYXIS_WEB_ROOT")]
    web_root: Option<PathBuf>,

    /// Comma-separated exact browser origins, besides this server's own, that may call
    /// /rpc, read /stream and open /realtime. Example: https://vela.example. Never `*`.
    #[arg(long, env = "PYXIS_ALLOWED_ORIGINS")]
    allowed_origins: Option<AllowedOrigins>,
}

#[derive(Subcommand, Debug)]
enum Command {
    Media {
        #[command(subcommand)]
        command: MediaCommand,
    },
    /// Operate peer federation of a running core through its control socket.
    Federation {
        /// State directory of the running core. Defaults as for the server.
        #[arg(long)]
        state_dir: Option<PathBuf>,
        #[command(subcommand)]
        command: FederationCommand,
    },
}

#[derive(Subcommand, Debug)]
enum MediaCommand {
    /// Make upgrades due for tracks without verified local audio. Stop the core first.
    RequestUpgrade {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        account: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(required = true)]
        tracks: Vec<String>,
    },
    /// Recover staged local audio with the 2026-11-24 zao manifest.
    ImportLocal {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    if let Some(Command::Federation { state_dir, command }) = &args.command {
        let state_dir = state_dir
            .clone()
            .or_else(|| args.state_dir.clone())
            .unwrap_or_else(|| default_state_dir(&ProcessEnv));
        let value = pyxis::federation::control::run_cli(&state_dir, command)
            .await
            .map_err(anyhow::Error::msg)?;
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    if let Some(Command::Media { command }) = args.command {
        let summary = match command {
            MediaCommand::RequestUpgrade {
                state_dir,
                account,
                dry_run,
                tracks,
            } => pyxis::fidelity_upgrades::request::run(&state_dir, account, tracks, dry_run)?,
            MediaCommand::ImportLocal {
                state_dir,
                manifest,
                dry_run,
            } => serde_json::to_value(pyxis::media::import_local::run(
                &state_dir, &manifest, dry_run,
            )?)?,
        };
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    // Operator stdout is JSON only. Preserve the server's existing log stream.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("PYXIS_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let settings = Settings::resolve(
        args.host,
        args.port,
        args.state_dir,
        args.web_root,
        args.allowed_origins,
        &ProcessEnv,
    );

    // Acquire before opening ProseQL. The engine requires one process owner per store, so
    // detecting a second server after the database opens is already too late.
    let _instance_lock = InstanceLock::acquire(&settings.state_dir)?;
    let store = Store::open(&settings.state_dir)?;

    tracing::info!(
        version = pyxis::version(),
        host = %settings.host,
        port = settings.port,
        state_dir = %settings.state_dir.display(),
        allowed_origins = ?settings.allowed_origins.iter().collect::<Vec<_>>(),
        api_url = %settings.api_url,
        "pyxis starting"
    );
    if let Some(warning) = &settings.api_url_warning {
        tracing::warn!(%warning, api_url = %settings.api_url, "advertising the bind address instead");
    }

    let plugins = PluginHost::discover(
        &settings.state_dir.join("plugins"),
        std::env::var_os("PATH").as_deref(),
        HostPolicy::default(),
    )?;
    let state = AppState::open_with_plugins(store.clone(), plugins)?
        .with_allowed_origins(settings.allowed_origins.clone())
        .with_api_url(settings.api_url.clone());
    // Opt-in (D41). Starts in the background; serving never waits for it.
    let federation = match FederationConfig::from_env(&ProcessEnv) {
        Ok(Some(mut config)) => Some(Federation::start(
            {
                config.api_url = settings.api_url.clone();
                config
            },
            store.clone(),
            Services {
                listen: state.listen.clone(),
                library: state.library.clone(),
                sessions: state.sessions.clone(),
                media: state.media.clone(),
                credentials: state.plugin_credentials.clone(),
            },
            Events {
                sessions: Arc::new(RealtimeSessionEvents(state.clone())),
                library: Arc::new(RealtimeLibraryEvents(state.clone())),
            },
        )),
        Ok(None) => None,
        Err(error) => {
            tracing::error!(%error, "federation configuration is invalid; serving without it");
            None
        }
    };
    let state = match &federation {
        Some(federation) => state.with_federation(federation.slot(), federation.failed()),
        None => state,
    };
    let media = state.media.clone();
    let served = api::serve(&settings, state).await;
    drop(federation);
    // Recordings a last search registered are still being committed: finish them first.
    if !media.settle_candidates(std::time::Duration::from_secs(10)) {
        tracing::warn!("stopping with source candidates not yet durable");
    }
    store.close()?;
    served
}
