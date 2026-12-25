//! The realtime socket against in-process cores that speak the realtime wire: each one
//! accepts a WebSocket, answers the hello with a welcome, and counts what it saw.
use super::*;
use crate::core::cores::{Cores, Known};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;

/// One core's realtime endpoint: how many sockets opened and how many closed.
struct RealtimeCore {
    port: u16,
    opened: Arc<AtomicUsize>,
    closed: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl RealtimeCore {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (opened, closed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (open, close) = (opened.clone(), closed.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                let (open, close) = (open.clone(), close.clone());
                tokio::spawn(async move {
                    // A plain HTTP request (a probe) is no WebSocket: it is dropped.
                    let Ok(mut ws) = accept_async(socket).await else {
                        return;
                    };
                    open.fetch_add(1, Ordering::SeqCst);
                    if let Some(Ok(Message::Text(_hello))) = ws.next().await {
                        let welcome = serde_json::json!({"_tag": "realtime.welcome",
                            "payload": {"contractId": CONTRACT}});
                        let _ = ws.send(Message::Text(welcome.to_string().into())).await;
                    }
                    while let Some(Ok(_)) = ws.next().await {}
                    close.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        RealtimeCore {
            port,
            opened,
            closed,
            task,
        }
    }
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }
    fn closed(&self) -> usize {
        self.closed.load(Ordering::SeqCst)
    }
}

impl Drop for RealtimeCore {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn next(notices: &mut mpsc::Receiver<Notice>) -> Notice {
    timeout(Duration::from_secs(10), notices.recv())
        .await
        .expect("a notice in time")
        .expect("realtime still runs")
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        sleep(Duration::from_millis(20)).await;
    }
}

/// asama, 2026-12-25: the socket stayed on the core it opened on. A switch made by a
/// request (or by the return to this host's core, PD16) left session updates coming from
/// the old core, and the session the player refreshed on reconnect was the old core's.
#[tokio::test]
async fn the_socket_follows_a_switch_of_core() {
    let (a, b) = (RealtimeCore::start().await, RealtimeCore::start().await);
    let known = vec![Known::address(&b.url()), Known::address(&a.url())];
    // b is first in trial order, so a socket on a would want to go back to b: b's HTTP
    // probe fails (it speaks only WebSocket), so the switch below is the only move.
    let client = Client::over(
        Cores::new(&a.url(), known.clone()),
        Some("pyx_dev_rt".into()),
    )
    .unwrap();
    let (tx, mut notices) = mpsc::channel(8);
    let socket = client.clone();
    let task = tokio::spawn(async move { socket.realtime(tx).await });
    assert!(matches!(next(&mut notices).await, Notice::Connected));
    assert_eq!((a.opened(), b.opened()), (1, 0));

    // Another list from the same core is no switch: the socket stays.
    client
        .cores
        .set(&a.url(), known.iter().rev().cloned().collect());
    sleep(Duration::from_millis(100)).await;
    assert_eq!(a.closed(), 0, "the same core keeps its socket");

    client.cores.set(&b.url(), known.clone());
    assert!(matches!(next(&mut notices).await, Notice::Disconnected));
    assert!(matches!(next(&mut notices).await, Notice::Connected));
    assert_eq!(b.opened(), 1, "the new socket is on the core in use");
    until("the old socket closes", || a.closed() == 1).await;
    task.abort();
}
