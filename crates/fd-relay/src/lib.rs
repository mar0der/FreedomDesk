//! FreedomDesk relay: pairs outbound host and viewer tunnels, then splices bytes.

pub mod client;
pub mod pairing;
pub mod server;

pub use client::dial_relay;
pub use pairing::PairingTable;