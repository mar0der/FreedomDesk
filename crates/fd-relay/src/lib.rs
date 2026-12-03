//! FreedomDesk relay: pairs outbound host and viewer tunnels, then splices bytes.

pub mod client;
pub mod pairing;
pub mod server;

pub use client::{dial_relay, dial_relay_opts, DialOptions, RelayError, WAIT_SILENCE};
pub use pairing::PairingTable;