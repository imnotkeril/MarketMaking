//! Binance spot FIX 4.4 order-entry layer (CODE-02, plan LAT-09 "FIX").
//!
//! Built only with the `fix` cargo feature (default off) and never wired into
//! execution: `main.rs` does not reference it, and [`FixOrderClient::new`]
//! needs a [`FixPermit`] that paper mode cannot get (see [`gate`]).
//!
//! Layers, bottom up:
//! - [`codec`]: SOH framing, `BodyLength (9)`, `CheckSum (10)`, zero-copy
//!   field access, a reusable encoder.
//! - [`messages`]: `Logon`, `NewOrderSingle`, `OrderCancelRequest`, `XCN`
//!   (cancel-replace) bodies; `ExecutionReport`, `OrderCancelReject`,
//!   `Reject` views.
//! - [`session`]: logon, sequence numbers, gap detection and recovery,
//!   heartbeats and test requests on an injected clock.
//! - [`client`]: orders, mapping of execution reports to
//!   `shared_core::market::ExecEvent`, unknown outcomes after a disconnect.
//! - [`signer`] and [`transport`]: seams. There is no key handling and no
//!   network transport in this codebase; the tests use a keyless signer and
//!   an in-memory scripted acceptor.
//!
//! Message specs: Binance spot FIX API documentation (`fix-api.md` of
//! `binance/binance-spot-api-docs`), sample messages used as golden tests.

pub mod client;
pub mod codec;
pub mod gate;
pub mod messages;
pub mod session;
pub mod signer;
pub mod transport;

#[cfg(test)]
mod mock;
#[cfg(test)]
mod tests;

pub use client::{ClientError, DisconnectCause, FixClientConfig, FixEvent, FixInstrument, FixOrder, FixOrderClient};
pub use gate::{FixPermit, GateRefusal};
pub use session::{GapPolicy, SessionConfig};
pub use signer::LogonSigner;
pub use transport::FixTransport;
