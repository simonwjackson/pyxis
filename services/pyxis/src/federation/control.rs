//! The operator control socket and the `pyxis federation` CLI (D44).
//!
//! `<state>/federation/control.sock`, mode 0600, one JSON line in and one JSON line out
//! per connection. Only the OS user that owns the state directory can reach it, which is
//! the same trust as reading the database. The public RPC contract is unchanged.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::Subcommand;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::engine::{Engine, Fault};
use super::records::AccountKey;
use super::transport::Dialer;

const MAX_REQUEST: usize = 64 * 1024;

pub fn socket_path(state_dir: &Path) -> PathBuf {
    state_dir.join("federation").join("control.sock")
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Request {
    Status,
    Invite {
        account: String,
    },
    Join {
        account: String,
        ticket: String,
        label: Option<String>,
    },
    JoinStatus {
        account: String,
    },
    Admit {
        account: String,
        code: String,
    },
    Refuse {
        account: String,
        code: String,
    },
    Remove {
        account: String,
        node: String,
    },
    Conflicts {
        account: String,
    },
    Resolve {
        account: String,
        domain: String,
        key: String,
        choice: String,
    },
    Readiness {
        account: String,
    },
    MediaPin {
        account: String,
        kind: String,
        id: String,
        pinned: bool,
    },
    #[serde(rename_all = "camelCase")]
    MediaAccept {
        account: String,
        file: Option<String>,
        #[serde(default)]
        undo: bool,
        #[serde(default)]
        dry_run: bool,
    },
    #[serde(rename_all = "camelCase")]
    MediaPull {
        account: String,
        to: Vec<String>,
        file: Option<String>,
        #[serde(default)]
        dry_run: bool,
    },
    Media {
        account: String,
    },
    /// Show this core's storage setting, or change it (D158).
    MediaStorage {
        #[serde(default)]
        limit: Option<super::media::storage::LimitSetting>,
        #[serde(default)]
        reserve: Option<super::media::storage::ReserveSetting>,
    },
    #[serde(rename_all = "camelCase")]
    MediaPermit {
        account: String,
        file: Option<String>,
        provenance: Option<String>,
        permit: bool,
        #[serde(default)]
        dry_run: bool,
    },
}

fn account_key(engine: &Engine, local: &str) -> Result<AccountKey, Fault> {
    engine
        .read(|s| s.binding_for_local(local).map(|b| b.account))
        .ok_or_else(|| format!("account '{local}' is not federated"))
}

async fn blocking<T: Send + 'static>(
    engine: &Arc<Engine>,
    f: impl FnOnce(&Engine) -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    let worker = engine.clone();
    crate::ambient::blocking(move || f(&worker))
        .await
        .map_err(|e| e.to_string())?
}

/// Run one operator request, given as the JSON the control socket reads, over `dialer`.
/// The federation fault campaign drives pairing, removal, readiness and media permits
/// through here.
#[cfg(test)]
pub(crate) async fn operate(
    engine: &Arc<Engine>,
    dialer: &impl Dialer,
    request: Value,
) -> Result<Value, Fault> {
    let request: Request =
        serde_json::from_value(request).map_err(|e| format!("bad request: {e}"))?;
    dispatch(engine, dialer, request).await
}

async fn dispatch(
    engine: &Arc<Engine>,
    dialer: &impl Dialer,
    request: Request,
) -> Result<Value, Fault> {
    match request {
        Request::Status => Ok(engine.status()),
        Request::Invite { account } => {
            let own = dialer.own(engine);
            blocking(engine, move |e| e.invite(own, &account)).await
        }
        Request::Join {
            account,
            ticket,
            label,
        } => {
            let label = label.unwrap_or_else(|| account.clone());
            engine.join(dialer, &account, &ticket, &label).await
        }
        Request::JoinStatus { account } => Ok(engine.join_status(&account)),
        Request::Admit { account, code } => {
            blocking(engine, move |e| e.admit(&account, &code, false)).await
        }
        Request::Refuse { account, code } => {
            blocking(engine, move |e| e.admit(&account, &code, true)).await
        }
        Request::Remove { account, node } => {
            blocking(engine, move |e| e.remove(&account, &node)).await
        }
        Request::Conflicts { account } => {
            let key = account_key(engine, &account)?;
            // Listing re-projects listed keys, which touches the store.
            blocking(engine, move |e| Ok(e.conflicts(&key))).await
        }
        Request::Resolve {
            account,
            domain,
            key,
            choice,
        } => {
            let account = account_key(engine, &account)?;
            blocking(engine, move |e| e.resolve(&account, &domain, &key, &choice)).await
        }
        Request::Readiness { account } => {
            let key = account_key(engine, &account)?;
            let evidence = super::sync::confirmation::gather(engine, dialer, key).await;
            blocking(engine, move |e| e.readiness(&account, &evidence)).await
        }
        Request::Media { account } => {
            let key = account_key(engine, &account)?;
            let evidence = super::sync::confirmation::placement(engine, dialer, key).await;
            blocking(engine, move |e| e.media_status(&account, &evidence)).await
        }
        Request::MediaStorage { limit, reserve } => {
            let change = super::media::storage::Change::new(limit, reserve);
            blocking(engine, move |e| {
                let report = if change.is_empty() {
                    e.media_storage()?
                } else {
                    e.media_storage_set(change)?
                };
                serde_json::to_value(report).map_err(|e| e.to_string())
            })
            .await
        }
        Request::MediaPin {
            account,
            kind,
            id,
            pinned,
        } => blocking(engine, move |e| e.media_pin(&account, &kind, &id, pinned)).await,
        Request::MediaAccept {
            account,
            file,
            undo,
            dry_run,
        } => {
            let key = account_key(engine, &account)?;
            let evidence = if undo {
                Default::default()
            } else {
                super::sync::confirmation::gather(engine, dialer, key).await
            };
            blocking(engine, move |e| {
                e.media_accept(&account, file.as_deref(), &evidence, !undo, dry_run)
            })
            .await
        }
        Request::MediaPull {
            account,
            to,
            file,
            dry_run,
        } => {
            let key = account_key(engine, &account)?;
            let evidence = super::sync::confirmation::gather(engine, dialer, key).await;
            engine
                .clone()
                .media_pull(account, evidence, to, file, dry_run)
                .await
        }
        Request::MediaPermit {
            account,
            file,
            provenance,
            permit,
            dry_run,
        } => {
            blocking(engine, move |e| {
                e.media_permit(&account, file, provenance, permit, dry_run)
            })
            .await
        }
    }
}

async fn handle(engine: &Arc<Engine>, stream: UnixStream) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    let mut reader = BufReader::new(read).take(MAX_REQUEST as u64);
    reader.read_line(&mut line).await?;
    let response = match serde_json::from_str::<Request>(&line) {
        Ok(request) => match dispatch(engine, &super::transport::Iroh, request).await {
            Ok(value) => json!({ "ok": true, "value": value }),
            Err(error) => json!({ "ok": false, "error": error }),
        },
        Err(error) => json!({ "ok": false, "error": format!("invalid request: {error}") }),
    };
    let mut bytes = serde_json::to_vec(&response)?;
    bytes.push(b'\n');
    write.write_all(&bytes).await?;
    write.shutdown().await
}

/// Serve until `stop`. A socket left by a crashed process is replaced; the instance lock
/// already proves no other server owns this state directory.
pub async fn serve(engine: Arc<Engine>, stop: CancellationToken) {
    let path = socket_path(&engine.state_dir);
    // Optional (D149): retried with backoff; the core and the sync loop run without it.
    let status = crate::optional_listener::ListenerStatus::new("federation control socket");
    let bind = || async {
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("{} permissions: {e}", path.display()))?;
        }
        Ok::<_, String>(listener)
    };
    let Some(listener) = crate::optional_listener::bind_with_retry(
        &status,
        crate::optional_listener::Backoff::DEFAULT,
        &stop,
        bind,
        |_| path.display().to_string(),
    )
    .await
    else {
        return;
    };
    let slots = Arc::new(Semaphore::new(8));
    loop {
        let accepted = tokio::select! {
            () = stop.cancelled() => break,
            accepted = listener.accept() => accepted,
        };
        let Ok((stream, _)) = accepted else { continue };
        let Ok(permit) = slots.clone().acquire_owned().await else {
            break;
        };
        let engine = engine.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = tokio::time::timeout(Duration::from_secs(60), handle(&engine, stream)).await;
        });
    }
    let _ = std::fs::remove_file(&path);
}

/// Send one request to the running core of `state_dir`. Retries the connection for up to
/// `wait` while the core starts.
pub async fn request(state_dir: &Path, request: Value, wait: Duration) -> Result<Value, String> {
    let path = socket_path(state_dir);
    let deadline = tokio::time::Instant::now() + wait;
    let stream = loop {
        match UnixStream::connect(&path).await {
            Ok(stream) => break stream,
            Err(error) if tokio::time::Instant::now() >= deadline => {
                return Err(format!(
                    "cannot reach the federation control socket {}: {error}; is the core running with PYXIS_FEDERATION=on?",
                    path.display()
                ))
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    };
    let (read, mut write) = stream.into_split();
    let mut bytes = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    write.write_all(&bytes).await.map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(read)
        .read_line(&mut line)
        .await
        .map_err(|e| e.to_string())?;
    let response: Value =
        serde_json::from_str(&line).map_err(|e| format!("invalid answer: {e}"))?;
    if response["ok"] == true {
        Ok(response["value"].clone())
    } else {
        Err(response["error"]
            .as_str()
            .unwrap_or("request failed")
            .to_string())
    }
}

/// `pyxis federation <command>`. Prints the core's JSON answer.
#[derive(Debug, Subcommand)]
pub enum FederationCommand {
    /// Node id, addresses, federated accounts, members and joins.
    Status,
    /// Issue a single-use ticket for one local account. Prints the ticket.
    Invite {
        #[arg(long)]
        account: String,
    },
    /// Ask to join through a ticket, for one local account. Prints the code to confirm.
    Join {
        #[arg(long)]
        account: String,
        #[arg(long)]
        ticket: String,
        #[arg(long)]
        label: Option<String>,
    },
    /// Show the state of this core's join for one local account.
    JoinStatus {
        #[arg(long)]
        account: String,
    },
    /// Admit the pending join that shows this code.
    Admit {
        #[arg(long)]
        account: String,
        #[arg(long)]
        code: String,
    },
    /// Refuse the pending join that shows this code.
    Refuse {
        #[arg(long)]
        account: String,
        #[arg(long)]
        code: String,
    },
    /// Remove a member core from one federated account.
    Remove {
        #[arg(long)]
        account: String,
        #[arg(long)]
        node: String,
    },
    /// Conflicting payloads, post-removal records and equivocations.
    Conflicts {
        #[arg(long)]
        account: String,
    },
    /// Settle one conflicting key by choosing one alternative id from `conflicts`.
    Resolve {
        #[arg(long)]
        account: String,
        #[arg(long)]
        domain: String,
        #[arg(long)]
        key: String,
        #[arg(long)]
        choice: String,
    },
    /// What would be lost if this core were switched off now.
    Readiness {
        #[arg(long)]
        account: String,
    },
    /// Accept the loss of permitted files only this core holds (`--file`, else all), so
    /// readiness lists them as consequences, not blockers; `--undo` takes it back (D114).
    MediaAccept {
        #[arg(long)]
        account: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long)]
        undo: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Ask named member cores (`--to`, repeatable) to keep the permitted files only this core
    /// holds (`--file`, else all) before it retires (D114).
    MediaPull {
        #[arg(long)]
        account: String,
        #[arg(long, required = true)]
        to: Vec<String>,
        #[arg(long)]
        file: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Keep an album, artist, playlist or shelf on this core (`--unpin` to stop). Pins copy
    /// first and are never evicted (D112).
    MediaPin {
        #[arg(long)]
        account: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        id: String,
        #[arg(long)]
        unpin: bool,
    },
    /// Media files with provenance and permission, and what the mirror wants and copies.
    Media {
        #[arg(long)]
        account: String,
    },
    /// Show this core's storage for copies, or change it: `--limit` (bytes, or a number with
    /// K, M, G or T, or `unlimited`) caps the bytes copies take; `--reserve` (a size, or
    /// `default`) is the free space every copy leaves on the media filesystem. Copies already
    /// here stay; new copies wait until they fit (D158).
    MediaStorage {
        #[arg(long, value_parser = parse_limit)]
        limit: Option<super::media::storage::LimitSetting>,
        #[arg(long, value_parser = parse_reserve)]
        reserve: Option<super::media::storage::ReserveSetting>,
    },
    /// Grant (default) or take back (`--forbid`) copy permission for one original file
    /// (`--file`) or every original of one provenance kind (`--provenance operatorImport`,
    /// `providerDownload` or `unknown`). `--dry-run` lists what would change.
    MediaPermit {
        #[arg(long)]
        account: String,
        #[arg(
            long,
            conflicts_with = "provenance",
            required_unless_present = "provenance"
        )]
        file: Option<String>,
        #[arg(long)]
        provenance: Option<String>,
        #[arg(long)]
        forbid: bool,
        #[arg(long)]
        dry_run: bool,
    },
}

impl FederationCommand {
    pub fn to_request(&self) -> Value {
        match self {
            FederationCommand::Status => json!({ "op": "status" }),
            FederationCommand::Invite { account } => json!({ "op": "invite", "account": account }),
            FederationCommand::Join {
                account,
                ticket,
                label,
            } => {
                json!({ "op": "join", "account": account, "ticket": ticket, "label": label })
            }
            FederationCommand::JoinStatus { account } => {
                json!({ "op": "joinStatus", "account": account })
            }
            FederationCommand::Admit { account, code } => {
                json!({ "op": "admit", "account": account, "code": code })
            }
            FederationCommand::Refuse { account, code } => {
                json!({ "op": "refuse", "account": account, "code": code })
            }
            FederationCommand::Remove { account, node } => {
                json!({ "op": "remove", "account": account, "node": node })
            }
            FederationCommand::Conflicts { account } => {
                json!({ "op": "conflicts", "account": account })
            }
            FederationCommand::Resolve {
                account,
                domain,
                key,
                choice,
            } => {
                json!({ "op": "resolve", "account": account, "domain": domain, "key": key, "choice": choice })
            }
            FederationCommand::Readiness { account } => {
                json!({ "op": "readiness", "account": account })
            }
            FederationCommand::Media { account } => {
                json!({ "op": "media", "account": account })
            }
            FederationCommand::MediaStorage { limit, reserve } => {
                json!({ "op": "mediaStorage", "limit": limit, "reserve": reserve })
            }
            FederationCommand::MediaPin {
                account,
                kind,
                id,
                unpin,
            } => {
                json!({ "op": "mediaPin", "account": account, "kind": kind, "id": id, "pinned": !unpin })
            }
            FederationCommand::MediaAccept {
                account,
                file,
                undo,
                dry_run,
            } => {
                json!({ "op": "mediaAccept", "account": account, "file": file, "undo": undo, "dryRun": dry_run })
            }
            FederationCommand::MediaPull {
                account,
                to,
                file,
                dry_run,
            } => {
                json!({ "op": "mediaPull", "account": account, "to": to, "file": file, "dryRun": dry_run })
            }
            FederationCommand::MediaPermit {
                account,
                file,
                provenance,
                forbid,
                dry_run,
            } => json!({
                "op": "mediaPermit", "account": account, "file": file,
                "provenance": provenance, "permit": !forbid, "dryRun": dry_run,
            }),
        }
    }
}

fn parse_limit(text: &str) -> Result<super::media::storage::LimitSetting, String> {
    use super::media::storage::{parse_size, LimitSetting};
    match text.trim() {
        "unlimited" => Ok(LimitSetting::Unlimited),
        size => parse_size(size).map(LimitSetting::Bytes),
    }
}

fn parse_reserve(text: &str) -> Result<super::media::storage::ReserveSetting, String> {
    use super::media::storage::{parse_size, ReserveSetting};
    match text.trim() {
        "default" => Ok(ReserveSetting::Default),
        size => parse_size(size).map(ReserveSetting::Bytes),
    }
}

pub async fn run_cli(state_dir: &Path, command: &FederationCommand) -> Result<Value, String> {
    request(state_dir, command.to_request(), Duration::from_secs(2)).await
}
