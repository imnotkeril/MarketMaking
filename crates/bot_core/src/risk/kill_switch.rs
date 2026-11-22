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

//!
//! Persistence (H-B16): the kill is also written to the durable `kill_state`
//! store (`dashboard_api::halt`) before step 2 and read at startup; this module
//! holds the pure pieces around it: [`cancel_until_flat`] (step 2, repeated
//! until every venue reports zero open orders, R-12) and [`AllVenuesDown`]
//! (the automatic "all venues down for > N s" trigger, R-13).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use shared_core::venues::VenueClient;
use tracing::{error, info, warn};

/// One venue as the kill watcher sees it: cancel everything, count what is
/// still open. Abstracted so the retry loop is testable without a venue.
#[async_trait]
pub trait FlatTarget: Send + Sync {
    fn label(&self) -> String;
    /// Cancels all open orders; returns how many were cancelled.
    async fn cancel_all(&self) -> Result<usize, String>;
    /// Number of orders the venue still reports open.
    async fn open_count(&self) -> Result<usize, String>;
}

#[async_trait]
impl FlatTarget for Arc<dyn VenueClient> {
    fn label(&self) -> String {
        self.name().to_string()
    }

    async fn cancel_all(&self) -> Result<usize, String> {
        VenueClient::cancel_all(self.as_ref()).await.map_err(|e| e.to_string())
    }

    async fn open_count(&self) -> Result<usize, String> {
        self.get_open_orders().await.map(|o| o.len()).map_err(|e| e.to_string())
    }
}

/// Bounds for [`cancel_until_flat`].
#[derive(Debug, Clone, Copy)]
pub struct CancelPolicy {
    pub max_passes: u32,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for CancelPolicy {
    fn default() -> Self {
        Self {
            max_passes: 10,
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(2),
        }
    }
}

/// Result of [`cancel_until_flat`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatOutcome {
    /// Every venue reported zero open orders after `passes` passes.
    Flat { passes: u32 },
    /// Retries exhausted; `(venue, open orders or None if unknown)` for the
    /// venues that were not confirmed flat.
    NotFlat { passes: u32, remaining: Vec<(String, Option<usize>)> },
}

/// Cancels all orders on every target and re-checks the open-order count,
/// repeating with exponential backoff until all report zero or
/// `policy.max_passes` is reached. Logs every pass.
pub async fn cancel_until_flat<T: FlatTarget>(targets: &[T], policy: CancelPolicy) -> FlatOutcome {
    let mut backoff = policy.initial_backoff;
    let mut remaining: Vec<(String, Option<usize>)> = Vec::new();
    for pass in 1..=policy.max_passes.max(1) {
        let results = futures_util::future::join_all(targets.iter().map(|t| async move {
            let label = t.label();
            let cancelled = t.cancel_all().await;
            let open = t.open_count().await;
            (label, cancelled, open)
        }))
        .await;

        remaining.clear();
        for (label, cancelled, open) in results {
            if let (Ok(c), Ok(o)) = (&cancelled, &open) {
                info!(pass, venue = %label, cancelled = c, open = o, "kill: cancel pass");
            } else {
                warn!(pass, venue = %label, cancel = ?cancelled, open = ?open, "kill: cancel pass error");
            }
            match open {
                Ok(0) => {}
                Ok(n) => remaining.push((label, Some(n))),
                Err(_) => remaining.push((label, None)),
            }
        }
        if remaining.is_empty() {
            info!(pass, "kill: every venue reports 0 open orders");
            return FlatOutcome::Flat { passes: pass };
        }
        if pass < policy.max_passes.max(1) {
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(policy.max_backoff);
        }
    }
    error!(?remaining, "kill: open orders remain after all cancel passes");
    FlatOutcome::NotFlat { passes: policy.max_passes.max(1), remaining }
}

/// Automatic kill trigger (R-13): every venue's data has been `Down` for more
/// than `threshold`. Fed once per health sample; any venue that is not down
/// resets the clock.
#[derive(Debug, Clone)]
pub struct AllVenuesDown {
    threshold: Duration,
    since: Option<Instant>,
}

impl AllVenuesDown {
    #[must_use]
    pub fn new(threshold: Duration) -> Self {
        Self { threshold, since: None }
    }

    /// Returns the kill reason once all venues have been down for longer than
    /// the threshold (and keeps returning it while that holds).
    pub fn observe(&mut self, now: Instant, all_down: bool) -> Option<String> {
        if !all_down {
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert(now);
        let down_for = now.saturating_duration_since(since);
        (down_for > self.threshold).then(|| {
            format!(
                "all_venues_down: no market data from any venue for {}s (limit {}s)",
                down_for.as_secs(),
                self.threshold.as_secs()
            )
        })
    }
}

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

    /// Venue double: `open` orders linger for the first `stubborn_passes`
    /// cancel passes, then the book is empty. `fail_count` makes `open_count`
    /// error.
    struct FakeVenue {
        name: &'static str,
        open: std::sync::atomic::AtomicUsize,
        stubborn_passes: usize,
        passes: std::sync::atomic::AtomicUsize,
        fail_count: bool,
    }

    impl FakeVenue {
        fn new(name: &'static str, open: usize, stubborn_passes: usize) -> Self {
            Self {
                name,
                open: open.into(),
                stubborn_passes,
                passes: 0.into(),
                fail_count: false,
            }
        }
    }

    #[async_trait]
    impl FlatTarget for FakeVenue {
        fn label(&self) -> String {
            self.name.to_string()
        }
        async fn cancel_all(&self) -> Result<usize, String> {
            let pass = self.passes.fetch_add(1, Ordering::SeqCst) + 1;
            if pass > self.stubborn_passes {
                return Ok(self.open.swap(0, Ordering::SeqCst));
            }
            Ok(0)
        }
        async fn open_count(&self) -> Result<usize, String> {
            if self.fail_count {
                return Err("venue unreachable".to_string());
            }
            Ok(self.open.load(Ordering::SeqCst))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_finish_in_one_pass_when_every_venue_is_already_flat() {
        let venues = [FakeVenue::new("binance", 0, 0), FakeVenue::new("kraken", 0, 0)];
        let out = cancel_until_flat(&venues, CancelPolicy::default()).await;
        assert_eq!(out, FlatOutcome::Flat { passes: 1 });
    }

    #[tokio::test(start_paused = true)]
    async fn should_repeat_cancel_until_every_venue_reports_zero_open() {
        // coinbase only lets go on its 3rd pass (an order inserted after the
        // first snapshot, R-12).
        let venues = [FakeVenue::new("binance", 0, 0), FakeVenue::new("coinbase", 2, 2)];
        let out = cancel_until_flat(&venues, CancelPolicy::default()).await;
        assert_eq!(out, FlatOutcome::Flat { passes: 3 });
        assert_eq!(venues[1].open_count().await, Ok(0));
    }

    #[tokio::test(start_paused = true)]
    async fn should_stop_after_max_passes_and_name_the_stuck_venue() {
        let venues = [FakeVenue::new("binance", 0, 0), FakeVenue::new("coinbase", 3, usize::MAX)];
        let policy = CancelPolicy { max_passes: 4, ..CancelPolicy::default() };
        let out = cancel_until_flat(&venues, policy).await;
        assert_eq!(
            out,
            FlatOutcome::NotFlat { passes: 4, remaining: vec![("coinbase".to_string(), Some(3))] }
        );
        assert_eq!(venues[1].passes.load(Ordering::SeqCst), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn should_treat_an_unreadable_open_count_as_not_flat() {
        let mut broken = FakeVenue::new("kraken", 0, 0);
        broken.fail_count = true;
        let policy = CancelPolicy { max_passes: 2, ..CancelPolicy::default() };
        let out = cancel_until_flat(&[broken], policy).await;
        assert_eq!(out, FlatOutcome::NotFlat { passes: 2, remaining: vec![("kraken".to_string(), None)] });
    }

    #[tokio::test(start_paused = true)]
    async fn should_back_off_between_passes_up_to_the_cap() {
        let venues = [FakeVenue::new("coinbase", 1, usize::MAX)];
        let policy = CancelPolicy {
            max_passes: 5,
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_millis(300),
        };
        let start = tokio::time::Instant::now();
        let _ = cancel_until_flat(&venues, policy).await;
        // sleeps between 5 passes: 100 + 200 + 300 + 300
        assert_eq!(start.elapsed(), Duration::from_millis(900));
    }

    fn at(secs: u64) -> Instant {
        // Instants only need to be ordered; anchor them on one base.
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_secs(secs)
    }

    #[test]
    fn all_down_tracker_fires_only_after_the_threshold() {
        let mut t = AllVenuesDown::new(Duration::from_secs(30));
        assert!(t.observe(at(0), true).is_none());
        assert!(t.observe(at(30), true).is_none(), "exactly N s is not > N s");
        let reason = t.observe(at(35), true).expect("fires");
        assert!(reason.starts_with("all_venues_down"), "{reason}");
        assert!(reason.contains("35s") && reason.contains("limit 30s"), "{reason}");
    }

    #[test]
    fn all_down_tracker_resets_when_any_venue_recovers() {
        let mut t = AllVenuesDown::new(Duration::from_secs(30));
        assert!(t.observe(at(0), true).is_none());
        assert!(t.observe(at(25), false).is_none());
        assert!(t.observe(at(40), true).is_none(), "clock restarted at 40");
        assert!(t.observe(at(65), true).is_none());
        assert!(t.observe(at(71), true).is_some());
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
