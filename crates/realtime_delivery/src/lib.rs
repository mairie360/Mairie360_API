//! Realtime delivery shared by the modules of the API (MAIR-1395).
//!
//! - [`relay`]: the Redis pub/sub relay that hands an event published by one replica to every
//!   replica, typed by the module that uses it;
//! - [`registry`]: the WebSocket connections a replica holds, per user;
//! - [`socket`]: the loop serving one upgraded connection (signals, keep-alive, token checks);
//! - [`supervision`]: the checks of the token a connection was opened with.

pub mod registry;
pub mod relay;
pub mod socket;
pub mod supervision;
