//! Wire protocol: contract, operation dispatch, HTTP transport and realtime fan-out.

pub mod contract;
pub mod contract_federation;
pub mod contract_sessions;
pub mod dispatch;
pub mod realtime;
pub mod transport;

pub(crate) mod retirement;
