use std::{
    env,
    fs::{self, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::Mutex,
};
use tracing_subscriber::EnvFilter;

pub fn init() -> io::Result<()> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))
        .ok_or(io::ErrorKind::NotFound)?;
    let dir = base.join("pyxis-player");
    fs::create_dir_all(&dir)?;
    let path = dir.join("player.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() > 8 << 20) {
        fs::rename(&path, dir.join("player.log.1"))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(Mutex::new(file))
        .with_env_filter(EnvFilter::new(
            "info,pyxis_player::audio=debug,pyxis_player::core=debug,pyxis_player::bridge=debug",
        ))
        .try_init()
        .map_err(io::Error::other)?;
    tracing::info!(pid = std::process::id(), "player started");
    Ok(())
}
