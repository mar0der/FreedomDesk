//! UI-free FreedomDesk viewer core.
//!
//! * [`session`]: connect (Noise + pinning), Hello/Welcome, reader/writer threads,
//!   latest-frame slot, input API, events, clean shutdown.
//! * [`gesture`]: pure touch-gesture to input mapping and the zoom/pan view transform.
//! * [`ffi`]: `extern "C"` API, declared in `include/freedomdesk.h`.
//!
//! No file I/O happens here: the identity is passed in as text and host pinning is the
//! caller's job (expected fingerprint or a trust callback), so a sandboxed shell
//! (iOS Keychain) keeps full control of secrets and the known-hosts store.

pub mod ffi;
pub mod gesture;
pub mod session;

pub use session::{
    connect, region_valid, CancelToken, ConnectConfig, CursorShape, Event, Frame, HostInfo, ViewerSession, MAX_DIM,
    MAX_SCREEN_DIM,
};
