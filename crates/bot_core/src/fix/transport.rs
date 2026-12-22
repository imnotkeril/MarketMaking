//! Byte transport seam under the FIX session.
//!
//! The only implementation is the in-memory mock acceptor used by the tests
//! (`fix::mock`). There is deliberately no socket or TLS implementation: the
//! FIX client never opens a network connection in this codebase.

use std::fmt;

/// Transport failure. Any error ends the session; the client reconnects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// The peer closed the connection.
    Closed,
    /// The connection could not be established.
    Refused(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("connection closed"),
            Self::Refused(why) => write!(f, "connection refused: {why}"),
        }
    }
}

impl std::error::Error for TransportError {}

/// A non-blocking, ordered byte stream to one FIX acceptor.
pub trait FixTransport {
    /// Opens a fresh connection (closing any previous one).
    fn connect(&mut self) -> Result<(), TransportError>;

    /// Queues `bytes` for sending, in order.
    fn send(&mut self, bytes: &[u8]) -> Result<(), TransportError>;

    /// Appends what has arrived to `buf` without blocking; returns the number
    /// of bytes appended (`0` = nothing yet).
    fn recv(&mut self, buf: &mut Vec<u8>) -> Result<usize, TransportError>;

    /// Closes the connection; later `send`/`recv` return [`TransportError::Closed`].
    fn close(&mut self);
}
