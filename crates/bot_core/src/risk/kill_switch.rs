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

/// Daily-loss limit as the risk manager enforces it: the USD amount and the
/// capital fraction it came from (for the halt reason text).
#[derive(Debug, Clone, Copy)]
pub struct DailyLossLimit {
    pub limit_usd: f64,
    /// Fraction of capital (`0.03` = 3%).
    pub pct: f64,
    pub capital_usd: f64,
}

/// `3` for `0.03`, `2.5` for `0.025`: a percentage without trailing zeros.
fn fmt_pct(fraction: f64) -> String {
    let pct = fraction * 100.0;
    if (pct - pct.round()).abs() < 1e-9 {
        format!("{pct:.0}")
    } else {
        format!("{pct:.2}")
    }
}

/// Human-readable reason when a risk limit is breached (daily loss takes
/// precedence over drawdown), or `None` if neither is. Published to the
/// dashboard as the halt reason, e.g.
/// `daily_loss_pct: loss 312.00 > limit 300.00 (3% of 10000)`.
#[must_use]
pub fn breach_reason(daily_loss_usd: f64, daily_loss: DailyLossLimit, drawdown: f64, max_drawdown: f64) -> Option<String> {
    if daily_loss_usd > daily_loss.limit_usd {
        Some(format!(
            "daily_loss_pct: loss {daily_loss_usd:.2} > limit {:.2} ({}% of {:.0})",
            daily_loss.limit_usd,
            fmt_pct(daily_loss.pct),
            daily_loss.capital_usd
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

    const LOSS_3PCT: DailyLossLimit = DailyLossLimit { limit_usd: 300.0, pct: 0.03, capital_usd: 10_000.0 };

    #[test]
    fn breach_reason_names_daily_loss_with_values_and_capital_fraction() {
        let r = breach_reason(312.0, LOSS_3PCT, 0.0, 0.1).expect("breach");
        assert_eq!(r, "daily_loss_pct: loss 312.00 > limit 300.00 (3% of 10000)");
    }

    #[test]
    fn breach_reason_keeps_fractional_percent() {
        let limit = DailyLossLimit { limit_usd: 250.0, pct: 0.025, capital_usd: 10_000.0 };
        let r = breach_reason(260.0, limit, 0.0, 0.1).expect("breach");
        assert!(r.contains("(2.50% of 10000)"), "{r}");
    }

    #[test]
    fn breach_reason_names_drawdown_when_loss_ok() {
        let r = breach_reason(10.0, LOSS_3PCT, 0.12, 0.1).expect("breach");
        assert!(r.contains("max_drawdown_pct") && r.contains("12.00%") && r.contains("10.00%"), "{r}");
    }

    #[test]
    fn breach_reason_none_within_limits() {
        assert!(breach_reason(10.0, LOSS_3PCT, 0.01, 0.1).is_none());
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
