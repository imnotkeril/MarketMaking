//! Construction gate of the FIX order client.
//!
//! [`super::FixOrderClient::new`] takes a [`FixPermit`], and the only way to get
//! one outside the tests is [`FixPermit::check`], which refuses unless the
//! existing live gates are open: `execution.mode: live` AND a binary built with
//! the `live` feature (the same two conditions `main.rs` checks before it
//! builds a live venue client). Paper mode therefore can never construct the
//! client, and nothing in `main.rs` asks for a permit: the FIX layer is not
//! wired into execution.

use std::fmt;

use crate::config::{ExecutionConfig, ExecutionMode};

/// Proof that the live gates allowed a FIX client to be built.
#[derive(Debug)]
pub struct FixPermit {
    _private: (),
}

/// Why a permit was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateRefusal {
    /// `execution.mode` is `paper`.
    PaperMode,
    /// `execution.mode: live`, but the binary was built without `live`.
    LiveFeatureOff,
}

impl fmt::Display for GateRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PaperMode => f.write_str("execution.mode is paper: the FIX order client is never built"),
            Self::LiveFeatureOff => f.write_str("execution.mode is live but the `live` feature is not compiled"),
        }
    }
}

impl std::error::Error for GateRefusal {}

impl FixPermit {
    /// Grants a permit only when `execution.mode: live` and the `live`
    /// feature is compiled in.
    pub fn check(execution: &ExecutionConfig) -> Result<Self, GateRefusal> {
        match execution.mode {
            ExecutionMode::Paper => Err(GateRefusal::PaperMode),
            ExecutionMode::Live if !cfg!(feature = "live") => Err(GateRefusal::LiveFeatureOff),
            ExecutionMode::Live => Ok(Self { _private: () }),
        }
    }

    /// Unit tests drive the client against the in-memory mock acceptor.
    #[cfg(test)]
    pub(crate) const fn for_tests() -> Self {
        Self { _private: () }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_mode_never_gets_a_permit() {
        // The default (unconfigured) execution config is paper.
        assert_eq!(FixPermit::check(&ExecutionConfig::default()).err(), Some(GateRefusal::PaperMode));
        let paper = ExecutionConfig { mode: ExecutionMode::Paper };
        assert_eq!(FixPermit::check(&paper).err(), Some(GateRefusal::PaperMode));
    }

    #[cfg(not(feature = "live"))]
    #[test]
    fn live_mode_without_the_live_feature_is_refused() {
        let live = ExecutionConfig { mode: ExecutionMode::Live };
        assert_eq!(FixPermit::check(&live).err(), Some(GateRefusal::LiveFeatureOff));
    }

    #[cfg(feature = "live")]
    #[test]
    fn live_mode_with_the_live_feature_is_allowed() {
        let live = ExecutionConfig { mode: ExecutionMode::Live };
        assert!(FixPermit::check(&live).is_ok());
    }

    #[test]
    fn the_runtime_never_asks_for_a_permit() {
        // The binary's execution wiring must not reach the FIX layer.
        let main_rs = include_str!("../main.rs");
        for needle in ["fix::", "FixPermit", "FixOrderClient"] {
            assert!(!main_rs.contains(needle), "main.rs references {needle}");
        }
    }
}
