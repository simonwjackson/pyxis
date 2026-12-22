//! Wire protocol: contract, operation dispatch, HTTP transport and realtime fan-out.

pub mod contract;
pub mod dispatch;
pub mod realtime;
pub mod transport;

pub(crate) mod abandon;
pub(crate) mod retirement;
