//! What keeps a WebSocket connection honest (MAIR-657): shared with the other streams of the API
//! through the `realtime_delivery` crate (MAIR-1395).

pub use realtime_delivery::supervision::*;
