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

/// Human-readable reason when a risk limit is breached (daily loss takes
/// precedence over drawdown), or `None` if neither is. Published to the
/// dashboard as the halt reason.
#[must_use]
pub fn breach_reason(daily_loss_usd: f64, daily_loss_limit_usd: f64, drawdown: f64, max_drawdown: f64) -> Option<String> {
    if daily_loss_usd > daily_loss_limit_usd {
        Some(format!(
            "daily_loss_limit_usd: loss {daily_loss_usd:.2} > limit {daily_loss_limit_usd:.2}"
        ))
    } else if drawdown > max_drawdown {
        Some(format!(
            "max_drawdown_pct: drawdown {:.2}% > limit {:.2}%",
            drawdown * 100.0,
            max_drawdown * 100.0
        ))
    } else {
        None
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn breach_reason_names_daily_loss_with_values() {
        let r = breach_reason(1511.0, 332.0, 0.0, 0.1).expect("breach");
        assert!(r.contains("daily_loss_limit_usd") && r.contains("1511.00") && r.contains("332.00"), "{r}");
    }

    #[test]
    fn breach_reason_names_drawdown_when_loss_ok() {
        let r = breach_reason(10.0, 332.0, 0.12, 0.1).expect("breach");
        assert!(r.contains("max_drawdown_pct") && r.contains("12.00%") && r.contains("10.00%"), "{r}");
    }

    #[test]
    fn breach_reason_none_within_limits() {
        assert!(breach_reason(10.0, 332.0, 0.01, 0.1).is_none());
    }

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
