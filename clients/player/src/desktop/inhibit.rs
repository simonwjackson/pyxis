use tokio::sync::watch;
use zbus::zvariant::OwnedFd;

struct Block(#[allow(dead_code)] OwnedFd);
impl Drop for Block {
    fn drop(&mut self) {
        tracing::info!("released logind sleep:idle inhibitor");
    }
}
async fn take() -> zbus::Result<Block> {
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
    tracing::info!("took logind sleep:idle inhibitor");
    Ok(Block(fd))
}
// A single descriptor follows transport intent, not decoder lifetimes. Dropping
// the sender (sign-out or shutdown) also drops the block, even during loading.
pub(super) fn start() -> watch::Sender<bool> {
    let (tx, mut rx) = watch::channel(false);
    tokio::spawn(async move {
        let mut held = None;
        while rx.changed().await.is_ok() {
            let playing = *rx.borrow_and_update();
            if !playing {
                held = None;
                continue;
            }
            if held.is_some() {
                continue;
            }
            match tokio::time::timeout(std::time::Duration::from_secs(5), take()).await {
                Ok(Ok(block)) => held = Some(block),
                Ok(Err(err)) => tracing::warn!(%err,"logind inhibition unavailable"),
                Err(_) => tracing::warn!("logind inhibition timed out"),
            }
        }
    });
    tx
}
