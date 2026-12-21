//! Test cores for cross-core session tests: real stores, one per core. `deliver` hands
//! one core's export to another through the same entry points the federation domain
//! calls, so tests cover ownership, handoff and recovery without the network.

use crate::accounts::{Accounts, AuthContext, Principal};
use crate::db::store::{AccountId, Store};
use crate::sessions::federated::{Effect, Projected};
use crate::sessions::remote::RemoteHandoff;
use crate::sessions::{SessionCommand, SessionError, Sessions};

pub(crate) struct Core {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) node: String,
    pub(crate) sessions: Sessions,
    /// Device that hosts this core's sessions.
    pub(crate) device: AuthContext,
}

pub(crate) fn device(id: &str) -> AuthContext {
    AuthContext {
        account_id: AccountId::new("default"),
        principal: Principal::Device { id: id.into() },
    }
}

pub(crate) fn account() -> AccountId {
    AccountId::new("default")
}

pub(crate) fn open(dir: &std::path::Path, node: &str) -> Sessions {
    let store = Store::open(dir).unwrap();
    Accounts::open(store.clone()).unwrap();
    let sessions = Sessions::open(store);
    sessions.recover().unwrap();
    sessions.federate(node).unwrap();
    sessions
}

impl Core {
    pub(crate) fn new(node: &str) -> Core {
        let dir = tempfile::tempdir().unwrap();
        let sessions = open(dir.path(), node);
        let device = device(&format!("{node}-device"));
        sessions.attach_device(&device_id_of(&device));
        Core {
            dir,
            node: node.into(),
            sessions,
            device,
        }
    }

    /// Stop the process without a goodbye and start it again on the same disk.
    pub(crate) fn restart(&mut self) {
        let fresh = open(self.dir.path(), &self.node);
        fresh.attach_device(&device_id_of(&self.device));
        self.sessions = fresh;
    }

    pub(crate) fn create(&self, name: &str) -> String {
        self.sessions.create(&self.device, name).unwrap().id
    }

    pub(crate) fn play(&self, id: &str, tracks: &[&str]) {
        let tracks = tracks.iter().map(|t| t.to_string()).collect();
        let add = SessionCommand::QueueAdd {
            track_ids: tracks,
            index: None,
        };
        self.sessions.command(&self.device, id, add).unwrap();
        self.sessions
            .command(&self.device, id, SessionCommand::Play)
            .unwrap();
    }

    pub(crate) fn queue(&self, id: &str) -> Vec<String> {
        self.sessions.get(&self.device, id).unwrap().unwrap().queue
    }

    pub(crate) fn handoff(&self, source: &str, target: &str) -> RemoteHandoff {
        self.sessions
            .request_handoff(&self.device, source, target)
            .unwrap()
            .0
    }
}

pub(crate) fn device_id_of(auth: &AuthContext) -> String {
    match &auth.principal {
        Principal::Device { id } => id.clone(),
        Principal::ApiToken { id, .. } => id.clone(),
    }
}

/// Everything `from` exports, projected on `to`. Returns the effects and conflicts.
pub(crate) fn deliver(from: &Core, to: &Core) -> (Vec<Effect>, Vec<String>) {
    let exported = from
        .sessions
        .federated_export(&account(), &from.node)
        .unwrap();
    let (mut effects, mut conflicts) = (Vec::new(), Vec::new());
    let mut take = |result: Result<(Projected, Vec<Effect>), SessionError>| {
        let (projected, more) = result.unwrap();
        if let Projected::Conflict(reason) = projected {
            conflicts.push(reason);
        }
        effects.extend(more);
    };
    let me = to.node.as_str();
    for summary in exported.summaries {
        take(to.sessions.apply_summary(&account(), me, summary));
    }
    // The engine projects keys in order, and `cancel/` sorts before `handoff/`.
    for cancel in &exported.cancels {
        take(to.sessions.note_cancel(&account(), me, cancel));
    }
    for request in &exported.requests {
        take(to.sessions.decide_request(&account(), me, request));
    }
    for release in &exported.releases {
        take(to.sessions.settle_release(&account(), me, release));
    }
    for accept in &exported.accepts {
        take(
            to.sessions
                .note_accept(&account(), accept)
                .map(|p| (p, Vec::new())),
        );
    }
    (effects, conflicts)
}
