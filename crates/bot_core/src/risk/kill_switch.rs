//! Kill switch (§8.3): a lock-free `Arc<AtomicBool>` checked by every
//! pre-trade check and read by all tasks. Triggers:
//! - Manual (dashboard button, PIN-gated)
//! - Daily loss limit breach
//! - Max drawdown breach
//! - Unrecoverable venue error on all venues
//! - `SIGTERM` / `SIGINT`
//!
//! Action on trigger (§8.3, executed by the caller in this order):
//! 1. Set `kill_switch = true` (this module — atomic, all tasks see
//!    immediately)
//! 2. Cancel all open orders on all venues (parallel) — [`crate::routing`]
//! 3. Log final position + P&L
//! 4. Flush DB write buffer — [`crate::persistence`]
//! 5. Alert
//! 6. Graceful shutdown

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Thin, `Clone`-able handle around the shared kill-switch atomic. Multiple
/// owners (Risk, signal handlers, control endpoints) can all hold a clone;
/// all observe the same underlying state.
#[derive(Clone)]
pub struct KillSwitch {
    flag: Arc<AtomicBool>,
}

impl KillSwitch {
    #[must_use]
    pub fn new(flag: Arc<AtomicBool>) -> Self {
        Self { flag }
    }

    /// Returns `true` if the kill switch has been triggered.
    #[must_use]
    pub fn is_triggered(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    /// Triggers the kill switch. Idempotent — safe to call from multiple
    /// sources (manual PIN, daily loss, drawdown, signal handler).
    pub fn trigger(&self) {
        self.flag.store(true, Ordering::Release);
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn starts_untriggered() {
        let ks = KillSwitch::new(Arc::new(AtomicBool::new(false)));
        assert!(!ks.is_triggered());
    }

    #[test]
    fn trigger_is_visible_to_clones() {
        let ks = KillSwitch::new(Arc::new(AtomicBool::new(false)));
        let clone = ks.clone();
        ks.trigger();
        assert!(clone.is_triggered());
    }

    #[test]
    fn trigger_is_idempotent() {
        let ks = KillSwitch::new(Arc::new(AtomicBool::new(false)));
        ks.trigger();
        ks.trigger();
        assert!(ks.is_triggered());
    }
}
