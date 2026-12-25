//! Peer federation per account (D41–D52).
//!
//! Each core is usable alone. Pairing another core for one local account adds a peer for
//! that account; there is no primary. The authority rules for every collection live in
//! `docs/architecture/federation-authority.md`; this module implements stage 1 (the
//! listen journal) and the interface later domains plug into.
//!
//! Layout:
//! - [`config`]: opt-in configuration. With `PYXIS_FEDERATION` unset nothing here runs.
//! - [`identity`]: the durable node key and domain-separated signatures.
//! - [`records`]: signed records, version vectors and the per-lane author logs.
//! - [`lane`]: log lanes, one per start of a core (D120).
//! - [`membership`]: admission and removal values and the authorization rule.
//! - [`state`]: the crash-safe federation state file.
//! - [`domain`]: the [`domain::Domain`] trait a replicated domain implements.
//! - [`listen_domain`]: the first domain, the listen journal.
//! - [`access_domain`]: which cores serve an account, and the device verifiers they issued.
//! - [`session_domain`]: playback sessions: host summaries and handoff across cores.
//! - [`plugin_domain`]: the account's plugin configuration, [`sealed`] to the members
//!   (D162).
//! - [`media`]: the media mirror: signed manifests and the byte channel (M20).
//! - [`engine`]: the background loop: export, rounds, joins, projection.
//! - [`pairing`], [`sync`], [`network`], [`wire`]: the peer protocol; `transport`: the seam
//!   between the protocols and the network (iroh in production); `links`:
//!   every live connection per peer, closed when a dial to that peer times out.
//! - [`control`]: the operator socket and the `pyxis federation` CLI.
//! - [`guard`]: the auto-claim marker that `accounts` reads; it imports nothing above it.
//!
//! Threading: the engine runs on the server's Tokio runtime. Disk commits and ProseQL work
//! run on the blocking pool. No lock is held across a network await.

pub mod access_domain;
pub mod config;
pub mod control;
pub mod domain;
pub mod engine;
pub mod guard;
pub mod identity;
pub mod lane;
pub mod library_domain;
mod library_rows;
mod links;
pub mod listen_domain;
pub mod media;
pub mod membership;
mod network;
mod pairing;
pub mod plugin_domain;
mod readiness;
pub mod records;
pub mod sealed;
pub mod session_domain;
#[cfg(test)]
mod simulation;
pub mod state;
mod sync;
mod transport;
mod wire;

pub use config::FederationConfig;
pub use engine::{Events, Federation, Services};
pub use records::{AccountKey, NodeId, Record, Version};
