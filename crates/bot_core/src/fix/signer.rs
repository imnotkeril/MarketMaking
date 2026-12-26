//! Logon signing seam.
//!
//! Binance signs `Logon <A>` with an Ed25519 key: the payload is
//! `MsgType|SenderCompID|TargetCompID|MsgSeqNum|SendingTime` joined by SOH, the
//! base64 signature goes into `RawData (96)` and the API key into
//! `Username (553)`. This module defines only the trait. The one
//! implementation lives in tests and holds no key: real key handling is
//! owner-blocked (LAT-09) and deliberately absent, so no build of this crate
//! can log on to a venue.

use std::fmt;

/// Why a signature could not be produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignError(pub String);

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "logon signing failed: {}", self.0)
    }
}

impl std::error::Error for SignError {}

/// Produces the `Logon <A>` credentials. Implementations must never log or
/// expose key material.
pub trait LogonSigner {
    /// `Username (553)`: the API key's public identifier.
    fn username(&self) -> &str;

    /// Base64 signature of `payload` for `RawData (96)`.
    fn sign(&self, payload: &[u8]) -> Result<String, SignError>;
}

/// Builds the signature payload into `out` (cleared first).
pub fn logon_payload(out: &mut Vec<u8>, sender: &str, target: &str, seq: u32, sending_time: &[u8]) {
    out.clear();
    out.push(b'A');
    for part in [sender.as_bytes(), target.as_bytes()] {
        out.push(super::codec::SOH);
        out.extend_from_slice(part);
    }
    out.push(super::codec::SOH);
    super::codec::push_u64(out, u64::from(seq));
    out.push(super::codec::SOH);
    out.extend_from_slice(sending_time);
}

/// Test-only signers: no keys, deterministic output.
#[cfg(test)]
pub mod test_signers {
    use std::cell::RefCell;

    use super::{LogonSigner, SignError};

    /// Returns a fixed signature and records every payload it was asked to
    /// sign (used to reproduce the documented `Logon <A>` sample).
    #[derive(Debug, Default)]
    pub struct FixedSigner {
        pub username: String,
        pub signature: String,
        pub payloads: RefCell<Vec<Vec<u8>>>,
    }

    impl LogonSigner for FixedSigner {
        fn username(&self) -> &str {
            &self.username
        }

        fn sign(&self, payload: &[u8]) -> Result<String, SignError> {
            self.payloads.borrow_mut().push(payload.to_vec());
            Ok(self.signature.clone())
        }
    }

    /// A keyless stand-in for Ed25519: `TEST-` + FNV-1a of the payload, so the
    /// mock acceptor can check the client signed the right fields.
    #[derive(Debug, Clone)]
    pub struct TestSigner {
        pub username: String,
        /// Makes `sign` fail (logon refused before anything is sent).
        pub fail: bool,
    }

    impl TestSigner {
        #[must_use]
        pub fn new(username: &str) -> Self {
            Self { username: username.to_string(), fail: false }
        }

        /// The signature `sign` returns for `payload`.
        #[must_use]
        pub fn expected(payload: &[u8]) -> String {
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for &b in payload {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            format!("TEST-{h:016x}")
        }
    }

    impl LogonSigner for TestSigner {
        fn username(&self) -> &str {
            &self.username
        }

        fn sign(&self, payload: &[u8]) -> Result<String, SignError> {
            if self.fail {
                return Err(SignError("test signer set to fail".to_string()));
            }
            Ok(Self::expected(payload))
        }
    }
}
