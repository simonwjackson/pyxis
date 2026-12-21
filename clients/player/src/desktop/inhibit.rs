use crate::core::session::Transport;
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Intent {
    Playing,
    BetweenTracks,
    Remote,
    Paused,
    Stopped,
}
impl Intent {
    fn blocks(self) -> bool {
        matches!(self, Self::Playing | Self::BetweenTracks)
    }
}
pub(super) fn decide(
    local: bool,
    transport: Transport,
    queued: bool,
    between_tracks: bool,
) -> Intent {
    if !local {
        return Intent::Remote;
    }
    match transport {
        Transport::Playing if queued && between_tracks => Intent::BetweenTracks,
        Transport::Playing if queued => Intent::Playing,
        Transport::Paused => Intent::Paused,
        _ => Intent::Stopped,
    }
}
use zbus::zvariant::OwnedFd;

struct Block {
    fd: Option<OwnedFd>,
    reason: Option<Intent>,
}
impl Drop for Block {
    fn drop(&mut self) {
        drop(self.fd.take());
        let reason = self
            .reason
            .map(|r| format!("{r:?}"))
            .unwrap_or_else(|| "Player closed".into());
        tracing::info!(%reason,"released logind sleep:idle inhibitor");
    }
}
async fn take(reason: Intent) -> zbus::Result<Block> {
    let bus = zbus::Connection::system().await?;
    let reply = bus
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "Inhibit",
            &(
                "sleep:idle",
                "Pyxis",
                "Playing music on this device",
                "block",
            ),
        )
        .await?;
    let fd = reply.body().deserialize::<OwnedFd>()?;
    tracing::info!(?reason, "took logind sleep:idle inhibitor");
    Ok(Block {
        fd: Some(fd),
        reason: None,
    })
}
// A single descriptor follows transport intent, not decoder lifetimes. Dropping
// the sender (sign-out or shutdown) also drops the block, even during loading.
pub(super) fn start() -> watch::Sender<Intent> {
    let (tx, mut rx) = watch::channel(Intent::Stopped);
    tokio::spawn(async move {
        let mut held: Option<Block> = None;
        while rx.changed().await.is_ok() {
            let reason = *rx.borrow_and_update();
            if !reason.blocks() {
                if let Some(mut block) = held.take() {
                    block.reason = Some(reason);
                }
                continue;
            }
            if held.is_some() {
                continue;
            }
            match tokio::time::timeout(std::time::Duration::from_secs(5), take(reason)).await {
                Ok(Ok(block)) => held = Some(block),
                Ok(Err(err)) => tracing::warn!(?reason,%err,"logind inhibition unavailable"),
                Err(_) => tracing::warn!(?reason, "logind inhibition timed out"),
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_blocks_across_track_gaps() {
        assert!(decide(true, Transport::Playing, true, false).blocks());
        assert!(decide(true, Transport::Playing, true, true).blocks());
    }
    #[test]
    fn remote_and_idle_states_never_block() {
        for gap in [false, true] {
            assert!(!decide(false, Transport::Playing, true, gap).blocks());
            assert!(!decide(true, Transport::Playing, false, gap).blocks());
            for transport in [Transport::Paused, Transport::Stopped, Transport::Ended] {
                assert!(!decide(true, transport, true, gap).blocks());
            }
        }
    }
}
