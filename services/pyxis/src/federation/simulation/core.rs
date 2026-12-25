//! One simulated core: the shipping `AppState` and federation `Engine` on a real state
//! directory, opened, crashed and reopened by the world.
//!
//! Every call into the core runs inside its seeded ambient. A core is opened exactly as
//! the server opens one (`AppState::open`, which recovers session intents, then
//! `Engine::open_core`, which projects and tells membership), minus the HTTP listener and
//! the network loop, which the world replaces. Its node key is written from the seed
//! before the first open, so node ids, and with them every merge order, replay exactly.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use serde_json::{json, Value};

use crate::api::AppState;
use crate::db::store::Store;
use crate::federation::config::FederationConfig;
use crate::federation::engine::Engine;
use crate::federation::records::{AccountKey, NodeId};
use crate::rpc::dispatch::RealtimeSessionEvents;
use crate::settings::EnvSource;

use super::ambient::{Clock, SimAmbient};
use super::net::{Net, SimDialer};

pub(super) struct Up {
    pub state: AppState,
    pub engine: Arc<Engine>,
}

pub(super) struct SimCore {
    pub dir: PathBuf,
    pub node: NodeId,
    pub ambient: Arc<SimAmbient>,
    /// The oracle's ambient: same clock, its own randomness, never crashes. A read or a
    /// play by the oracle never moves this core's armed crash or its random stream.
    observer: Arc<SimAmbient>,
    pub up: Option<Up>,
    /// Switched off for good: never opened again.
    pub gone: bool,
    dialer: SimDialer,
}

struct SimEnv;

impl EnvSource for SimEnv {
    fn get(&self, key: &str) -> Option<String> {
        match key {
            "PYXIS_FEDERATION" => Some("on".into()),
            "PYXIS_FEDERATION_RELAY" => Some("disabled".into()),
            "PYXIS_FEDERATION_INTERVAL_MS" => Some("1000".into()),
            // Small turns: a copy takes several passes, so crashes land mid-transfer.
            "PYXIS_FEDERATION_MEDIA_TURN_BYTES" => Some("65536".into()),
            _ => None,
        }
    }
}

fn config() -> FederationConfig {
    FederationConfig::from_env(&SimEnv)
        .expect("simulation config")
        .expect("federation on")
}

impl SimCore {
    pub(super) fn new(
        index: usize,
        root: &std::path::Path,
        seed: u64,
        clock: Clock,
        net: &Net,
    ) -> SimCore {
        let dir = root.join(format!("c{index}"));
        let ambient = SimAmbient::new(clock.clone(), seed, index);
        let observer = SimAmbient::new(clock, !seed, index);
        let mut secret = [0u8; 32];
        for chunk in secret.chunks_mut(8) {
            chunk.copy_from_slice(&ambient.draw().to_le_bytes());
        }
        let key_dir = dir.join("federation");
        std::fs::create_dir_all(&key_dir).expect("state dir");
        std::fs::write(key_dir.join("node.key"), secret).expect("node key");
        let node = iroh::SecretKey::from_bytes(&secret).public();
        net.register(node, ambient.clone());
        SimCore {
            dir,
            node,
            ambient,
            observer,
            up: None,
            gone: false,
            dialer: SimDialer {
                net: net.clone(),
                me: node,
            },
        }
    }

    pub(super) fn is_up(&self) -> bool {
        self.up.is_some() && !self.ambient.dead()
    }

    /// Start the process on its disk. A crash while opening leaves the core down.
    pub(super) fn open(&mut self, net: &Net) -> Result<(), String> {
        self.ambient.revive();
        let dir = self.dir.clone();
        let node = self.node;
        let opened = crate::ambient::with(self.ambient.clone(), || -> Result<Up, String> {
            let store = Store::open(&dir).map_err(|e| e.to_string())?;
            let state = AppState::open(store.clone()).map_err(|e| e.to_string())?;
            let events = crate::federation::engine::Events {
                sessions: Arc::new(RealtimeSessionEvents(state.clone())),
                library: Arc::new(crate::rpc::dispatch::RealtimeLibraryEvents(state.clone())),
            };
            let engine = Engine::open_core(
                config(),
                store,
                crate::federation::Services {
                    listen: state.listen.clone(),
                    library: state.library.clone(),
                    sessions: state.sessions.clone(),
                    media: state.media.clone(),
                    credentials: state.plugin_credentials.clone(),
                },
                events,
            )?;
            let engine = Arc::new(engine);
            // D113 as `Federation::start` registers it, dialing over the simulated network:
            // peer playback runs the shipping code and is judged only through `/stream`.
            if let Some(mirror) = engine.mirror() {
                mirror.media.set_peer_source(Arc::new(
                    crate::federation::media::peer::EnginePeers::new(
                        Arc::downgrade(&engine),
                        SimDialer {
                            net: net.clone(),
                            me: node,
                        },
                    ),
                ));
            }
            let slot: Arc<OnceLock<Arc<Engine>>> = Arc::default();
            let _ = slot.set(engine.clone());
            Ok(Up {
                state: state.with_federation(slot, Default::default()),
                engine,
            })
        });
        match opened {
            Ok(up) if !self.ambient.dead() => {
                net.set_engine(self.node, Some(up.engine.clone()));
                self.up = Some(up);
                Ok(())
            }
            Ok(_) => Err("crashed while opening".into()),
            Err(error) => {
                self.ambient.kill();
                Err(error)
            }
        }
    }

    /// The process dies now: memory is gone, the disk stays.
    pub(super) fn crash(&mut self, net: &Net) {
        self.ambient.kill();
        net.set_engine(self.node, None);
        self.up = None;
    }

    /// Drop a core whose armed crash fired during the last call.
    pub(super) fn reap(&mut self, net: &Net) -> bool {
        if self.up.is_some() && self.ambient.dead() {
            self.crash(net);
            return true;
        }
        false
    }

    fn with<R>(&self, f: impl FnOnce(&Up) -> R) -> Option<R> {
        let up = self.up.as_ref().filter(|_| !self.ambient.dead())?;
        Some(crate::ambient::with(self.ambient.clone(), || f(up)))
    }

    /// Read this core's services as the oracle, inside the observer ambient.
    pub(super) fn observe<R>(&self, f: impl FnOnce(&AppState, &Engine) -> R) -> Option<R> {
        let up = self.up.as_ref().filter(|_| !self.ambient.dead())?;
        Some(crate::ambient::with(self.observer.clone(), || {
            f(&up.state, &up.engine)
        }))
    }

    /// An RPC by the oracle (a read), inside the observer ambient.
    pub(super) fn observe_rpc(&self, bearer: Option<&str>, tag: &str, payload: Value) -> Value {
        let body = serde_json::to_vec(&json!({ "_tag": tag, "payload": payload })).expect("json");
        self.observe(|state, _| {
            let response = match crate::rpc::transport::decode_request(&body) {
                Ok(request) => crate::rpc::transport::answer(state, request, bearer),
                Err(rejected) => *rejected,
            };
            serde_json::to_value(response).expect("response json")
        })
        .unwrap_or_else(|| json!({ "down": true }))
    }

    /// One RPC through the real decode, authentication, scope check and dispatch.
    /// `{"down": true}` when the core is not running.
    pub(super) fn rpc(&self, bearer: Option<&str>, tag: &str, payload: Value) -> Value {
        let body = serde_json::to_vec(&json!({ "_tag": tag, "payload": payload })).expect("json");
        self.with(|up| {
            let response = match crate::rpc::transport::decode_request(&body) {
                Ok(request) => crate::rpc::transport::answer(&up.state, request, bearer),
                Err(rejected) => *rejected,
            };
            serde_json::to_value(response).expect("response json")
        })
        .unwrap_or_else(|| json!({ "down": true }))
    }

    /// One operator request through the control socket's dispatcher.
    pub(super) async fn operate(&self, request: Value) -> Result<Value, String> {
        let engine = self.engine().ok_or("down")?;
        crate::ambient::scope(
            self.ambient.clone(),
            crate::federation::control::operate(&engine, &self.dialer, request),
        )
        .await
    }

    pub(super) fn engine(&self) -> Option<Arc<Engine>> {
        self.up
            .as_ref()
            .filter(|_| !self.ambient.dead())
            .map(|up| up.engine.clone())
    }

    pub(super) fn state(&self) -> Option<&AppState> {
        self.up
            .as_ref()
            .filter(|_| !self.ambient.dead())
            .map(|up| &up.state)
    }

    /// Run `f` against this core's services inside its ambient.
    pub(super) fn inside<R>(&self, f: impl FnOnce(&AppState, &Engine) -> R) -> Option<R> {
        self.with(|up| f(&up.state, &up.engine))
    }

    /// What one tick of the network loop does locally: export every bound account.
    pub(super) fn export(&self) {
        self.inside(|_, engine| {
            for (account, _) in engine.active() {
                let _ = engine.export(&account);
            }
        });
    }

    /// One sync round with `peer` per account both hold, as the network loop starts them.
    pub(super) async fn round(&self, peer: NodeId, account: Option<AccountKey>) -> usize {
        let Some(engine) = self.engine() else {
            return 0;
        };
        let mut ran = 0;
        for (key, _) in engine.active() {
            if account.is_some_and(|a| a != key) {
                continue;
            }
            let initiated = crate::federation::sync::initiate(&engine, &self.dialer, peer, key);
            let _ = crate::ambient::scope(self.ambient.clone(), initiated).await;
            ran += 1;
        }
        ran
    }

    pub(super) async fn poll_joins(&self) {
        let Some(engine) = self.engine() else { return };
        let polled = crate::federation::pairing::poll_joins(&engine, &self.dialer);
        crate::ambient::scope(self.ambient.clone(), polled).await;
    }

    /// One media mirror pass per bound account.
    pub(super) async fn media_pass(&self) {
        let Some(engine) = self.engine() else { return };
        for (account, local) in engine.active() {
            let pass =
                crate::federation::media::transfer::pass(&engine, &self.dialer, account, &local);
            let _ = crate::ambient::scope(self.ambient.clone(), pass).await;
        }
    }

    /// `GET /stream/<track>` through the real stream router, as the oracle (observer
    /// ambient): status and body. This is the evidence of playability: serving verifies
    /// the digest and quarantines a changed file (D84); a listing does not.
    pub(super) async fn play(&self, bearer: &str, track: &str) -> Option<(u16, Vec<u8>)> {
        use tower::ServiceExt;
        let state = self.state()?.clone();
        let request = axum::http::Request::get(format!("/stream/{track}"))
            .header("authorization", format!("Bearer {bearer}"))
            .body(axum::body::Body::empty())
            .ok()?;
        let served = crate::ambient::scope(self.observer.clone(), async move {
            let response = crate::api::stream_router(state)
                .oneshot(request)
                .await
                .ok()?;
            let status = response.status().as_u16();
            let bytes = axum::body::to_bytes(response.into_body(), 64 << 20)
                .await
                .ok()?;
            Some((status, bytes.to_vec()))
        });
        served.await
    }
}
