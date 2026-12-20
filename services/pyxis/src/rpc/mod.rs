//! Wire protocol: contract, operation dispatch, HTTP transport and realtime fan-out.

pub mod contract;
pub mod contract_conflicts;
pub mod dispatch;
pub mod realtime;
pub mod transport;

pub(crate) mod retirement;
