//! Trading alert rules (ALERT-01) of the `bot`: position near its limit, daily
//! loss near the kill limit, a slow venue, no fills for long.
//!
//! An alert only informs: it goes to `alert_tx` (dashboard and `alerts` table)
//! and nothing here reads or changes risk, orders or limits. Each rule tells
//! its cause once and again only after the cause has gone: a level must fall
//! clearly below its threshold ([`CLEAR_AT`]), the no-fills rule needs a fill.
//! A bot that does not trade (paused, killed, shutting down) raises none of
//! them.

use std::collections::HashMap;

use chrono::{DateTime, TimeDelta, Utc};
use shared_core::math::to_f64;
use shared_core::types::{
    Alert, AlertKind, AlertSeverity, HealthSnapshot, PnLState, PositionState, RunMode, Venue,
};
use tokio::task::JoinHandle;

use crate::bus::Bus;
use crate::config::AlertsConfig;
use crate::monitors::NowFn;

/// What a rule looks at.
#[derive(Debug, Clone, Copy)]
pub enum Input<'a> {
    Position(&'a PositionState),
    PnL(&'a PnLState),
    Health(&'a HealthSnapshot),
    Fill,
    /// The engine published a quote: the bot is quoting.
    Quote,
}

/// A raised level rule may be told again once the value is below this share of
/// its threshold, so a value hovering at the threshold is told once.
const CLEAR_AT: f64 = 0.9;
/// Longest pause between two quotes that still counts as quoting: the cycle
/// quotes every `quoting.cycle_interval_ms` while a venue has fresh data.
const QUOTE_GAP_SECS: i64 = 10;

/// Latch of a threshold rule.
#[derive(Debug, Default)]
struct Level {
    raised: bool,
}

impl Level {
    /// `true` once per crossing of `raise_at`.
    fn crossed(&mut self, value: f64, raise_at: f64) -> bool {
        if value < raise_at * CLEAR_AT {
            self.raised = false;
        }
        let new = !self.raised && value >= raise_at;
        self.raised |= new;
        new
    }
}

/// One venue's latency: since when it has been above the threshold.
#[derive(Debug, Default)]
struct Slow {
    since: Option<DateTime<Utc>>,
    raised: bool,
}

/// State of the rules between two inputs.
pub struct TradingAlerts {
    cfg: AlertsConfig,
    daily_loss_limit_usd: f64,
    latency_is_measured: bool,
    position: Level,
    daily_loss: Level,
    slow: HashMap<Venue, Slow>,
    /// Time quoted since the last fill.
    unfilled: TimeDelta,
    last_quote: Option<DateTime<Utc>>,
    no_fill_raised: bool,
}

impl TradingAlerts {
    /// `latency_is_measured`: the venue clients measure their latency. The
    /// paper ones repeat the configured model, which says nothing about a venue.
    #[must_use]
    pub fn new(cfg: AlertsConfig, daily_loss_limit_usd: f64, latency_is_measured: bool) -> Self {
        Self {
            cfg,
            daily_loss_limit_usd,
            latency_is_measured,
            position: Level::default(),
            daily_loss: Level::default(),
            slow: HashMap::new(),
            unfilled: TimeDelta::zero(),
            last_quote: None,
            no_fill_raised: false,
        }
    }

    /// The alert `input` gives rise to, if any. With `running` false the rules
    /// start over: whatever still holds after a resume is told again.
    pub fn observe(&mut self, running: bool, input: Input<'_>, now: DateTime<Utc>) -> Option<Alert> {
        if !running {
            *self = Self::new(self.cfg, self.daily_loss_limit_usd, self.latency_is_measured);
            return None;
        }
        let (kind, venue, message) = match input {
            Input::Position(p) => (AlertKind::RiskWarning, None, self.position(p)?),
            Input::PnL(p) => (AlertKind::RiskWarning, None, self.daily_loss(p)?),
            Input::Health(h) => (AlertKind::VenueError, Some(h.venue), self.latency(h)?),
            Input::Quote => (AlertKind::System, None, self.quoted(now)?),
            Input::Fill => {
                self.unfilled = TimeDelta::zero();
                self.no_fill_raised = false;
                return None;
            }
        };
        Some(Alert { severity: AlertSeverity::Warning, kind, venue, message, timestamp: now })
    }

    fn position(&mut self, p: &PositionState) -> Option<String> {
        let share = self.cfg.position_share;
        // No limit until the first mid price has been seen.
        if share <= 0.0 || p.max_allowed_eth.is_zero() {
            return None;
        }
        self.position
            .crossed(p.utilization_pct, share * 100.0)
            .then(|| format!("position near limit: {:.0}% of it used (alert at {:.0}%)", p.utilization_pct, share * 100.0))
    }

    fn daily_loss(&mut self, p: &PnLState) -> Option<String> {
        let (share, limit) = (self.cfg.daily_loss_share, self.daily_loss_limit_usd);
        if share <= 0.0 || limit <= 0.0 {
            return None;
        }
        let loss = -to_f64(p.daily_pnl?);
        self.daily_loss.crossed(loss, share * limit).then(|| {
            format!("daily loss near limit: {loss:.2} USD of {limit:.2} (alert at {:.0}%)", share * 100.0)
        })
    }

    fn latency(&mut self, h: &HealthSnapshot) -> Option<String> {
        let limit = self.cfg.venue_latency_ms;
        if !self.latency_is_measured || limit <= 0.0 {
            return None;
        }
        let slow = self.slow.entry(h.venue).or_default();
        let Some(ms) = h.latency_ms else {
            // Nobody knows what was in between: the hold starts over.
            slow.since = None;
            return None;
        };
        if ms <= limit {
            slow.since = None;
            slow.raised &= ms >= limit * CLEAR_AT;
            return None;
        }
        let since = *slow.since.get_or_insert(h.timestamp);
        let secs = (h.timestamp - since).num_seconds();
        if slow.raised || u64::try_from(secs).unwrap_or(0) < self.cfg.venue_latency_secs {
            return None;
        }
        slow.raised = true;
        Some(format!("venue latency high: {} {ms:.0} ms, above {limit:.0} ms for {secs} s", h.venue))
    }

    /// Counts the time between quotes; a longer pause (stale data, no quotes)
    /// does not count.
    fn quoted(&mut self, now: DateTime<Utc>) -> Option<String> {
        if let Some(last) = self.last_quote.replace(now) {
            let gap = now - last;
            if gap > TimeDelta::zero() && gap <= TimeDelta::seconds(QUOTE_GAP_SECS) {
                self.unfilled += gap;
            }
        }
        let mins = self.cfg.no_fill_mins;
        if mins == 0 || self.no_fill_raised || u64::try_from(self.unfilled.num_minutes()).unwrap_or(0) < mins {
            return None;
        }
        self.no_fill_raised = true;
        Some(format!("no fills for {mins} min of quoting"))
    }
}

/// Feeds the rules from the bus and publishes what they raise.
pub fn spawn(bus: &Bus, cfg: AlertsConfig, daily_loss_limit_usd: f64, latency_is_measured: bool, now: NowFn) -> JoinHandle<()> {
    let bus = bus.clone();
    // Subscribe before spawning so nothing sent right after this call is lost.
    let mut position_rx = bus.subscribe_positions();
    let mut pnl_rx = bus.subscribe_pnl();
    let mut health_rx = bus.subscribe_health();
    let mut fill_rx = bus.subscribe_fills();
    let mut quote_rx = bus.subscribe_quotes();

    tokio::spawn(async move {
        let mut rules = TradingAlerts::new(cfg, daily_loss_limit_usd, latency_is_measured);
        while !bus.is_shutdown() {
            let (position, pnl, health);
            let input = tokio::select! {
                Ok(p) = position_rx.recv() => { position = p; Input::Position(&position) }
                Ok(p) = pnl_rx.recv() => { pnl = p; Input::PnL(&pnl) }
                Ok(h) = health_rx.recv() => { health = h; Input::Health(&health) }
                Ok(_) = fill_rx.recv() => Input::Fill,
                Ok(_) = quote_rx.recv() => Input::Quote,
                // Only if every channel lagged at once: `bus` keeps the senders.
                else => continue,
            };
            let running = !bus.is_killed() && !bus.is_shutdown() && bus.run_mode().await == RunMode::Running;
            if let Some(alert) = rules.observe(running, input, now()) {
                let _ = bus.alert_tx.send(alert);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::Duration;

    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use shared_core::types::{Fill, Quote, Side, VenueStatus};

    use super::*;

    fn cfg() -> AlertsConfig {
        AlertsConfig {
            position_share: 0.80,
            daily_loss_share: 0.80,
            venue_latency_ms: 200.0,
            venue_latency_secs: 60,
            no_fill_mins: 30,
        }
    }

    /// Daily loss limit 300 USD: the alert starts at 240.
    fn rules() -> TradingAlerts {
        with(cfg())
    }

    /// Rules of a live bot: its latency numbers are measured.
    fn with(cfg: AlertsConfig) -> TradingAlerts {
        TradingAlerts::new(cfg, 300.0, true)
    }

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + chrono::Duration::seconds(secs)
    }

    /// A position using `pct` percent of the limit.
    fn position(pct: f64) -> PositionState {
        PositionState { max_allowed_eth: dec!(2), utilization_pct: pct, ..PositionState::default() }
    }

    fn pnl(daily: Option<Decimal>) -> PnLState {
        let zero = Decimal::ZERO;
        PnLState {
            realized: zero,
            unrealized_mid: zero,
            fees_paid: zero,
            net: zero,
            spread_capture: zero,
            inventory_risk: zero,
            adverse_selection: zero,
            daily_pnl: daily,
            timestamp: at(0),
        }
    }

    fn health(venue: Venue, latency_ms: Option<f64>, secs: i64) -> HealthSnapshot {
        HealthSnapshot { venue, status: VenueStatus::Connected, latency_ms, update_rate: None, timestamp: at(secs) }
    }

    fn see_position(r: &mut TradingAlerts, pct: f64) -> Option<String> {
        r.observe(true, Input::Position(&position(pct)), at(0)).map(|a| a.message)
    }

    fn see_loss(r: &mut TradingAlerts, daily: Option<Decimal>) -> Option<String> {
        r.observe(true, Input::PnL(&pnl(daily)), at(0)).map(|a| a.message)
    }

    fn see_latency(r: &mut TradingAlerts, venue: Venue, latency_ms: Option<f64>, secs: i64) -> Option<Alert> {
        r.observe(true, Input::Health(&health(venue, latency_ms, secs)), at(secs))
    }

    /// Quotes every 5 s from `from` to `to` (seconds), as a quoting bot does;
    /// returns when an alert came.
    fn quoting(r: &mut TradingAlerts, from: i64, to: i64) -> Vec<i64> {
        (from..=to).step_by(5).filter(|t| r.observe(true, Input::Quote, at(*t)).is_some()).collect()
    }

    #[test]
    fn position_near_its_limit_is_told_once_per_episode() {
        let mut r = rules();
        assert_eq!(see_position(&mut r, 79.0), None);
        let msg = see_position(&mut r, 85.0).expect("85 % of the limit");
        assert!(msg.contains("85%"), "{msg}");
        assert_eq!(see_position(&mut r, 85.0), None, "not on every tick");
        // Just under the threshold is the same episode: no flapping.
        assert_eq!(see_position(&mut r, 78.0), None);
        assert_eq!(see_position(&mut r, 85.0), None);
        assert_eq!(see_position(&mut r, 10.0), None);
        assert!(see_position(&mut r, 80.0).is_some(), "again after it was gone");
    }

    #[test]
    fn position_without_a_limit_or_without_a_position_is_silent() {
        let mut r = rules();
        let no_limit = PositionState { utilization_pct: 95.0, ..PositionState::default() };
        assert_eq!(r.observe(true, Input::Position(&no_limit), at(0)), None);
        assert_eq!(see_position(&mut r, 0.0), None);
        let mut off = with(AlertsConfig { position_share: 0.0, ..cfg() });
        assert_eq!(see_position(&mut off, 100.0), None, "0 switches the rule off");
    }

    #[test]
    fn daily_loss_near_the_limit_is_told_once_per_episode() {
        let mut r = rules();
        assert_eq!(see_loss(&mut r, Some(dec!(-200))), None);
        assert_eq!(see_loss(&mut r, Some(dec!(500))), None, "a gain is no loss");
        let msg = see_loss(&mut r, Some(dec!(-250))).expect("250 of 300");
        assert!(msg.contains("250.00") && msg.contains("300.00"), "{msg}");
        assert_eq!(see_loss(&mut r, Some(dec!(-260))), None);
        assert_eq!(see_loss(&mut r, None), None, "no figure changes nothing");
        assert_eq!(see_loss(&mut r, Some(dec!(-260))), None);
        assert_eq!(see_loss(&mut r, Some(dec!(0))), None);
        assert!(see_loss(&mut r, Some(dec!(-240))).is_some(), "again after it was gone");
        assert_eq!(see_loss(&mut TradingAlerts::new(cfg(), 0.0, true), Some(dec!(-250))), None, "no limit set");
        let mut off = with(AlertsConfig { daily_loss_share: 0.0, ..cfg() });
        assert_eq!(see_loss(&mut off, Some(dec!(-299))), None, "0 switches the rule off");
    }

    #[test]
    fn a_venue_that_stays_slow_is_told_once() {
        let mut r = rules();
        let v = Venue::Binance;
        assert_eq!(see_latency(&mut r, v, Some(200.0), 0), None, "at the threshold");
        assert_eq!(see_latency(&mut r, v, Some(350.0), 5), None);
        assert_eq!(see_latency(&mut r, v, Some(350.0), 64), None, "59 s");
        let alert = see_latency(&mut r, v, Some(350.0), 65).expect("60 s");
        assert_eq!((alert.venue, alert.kind), (Some(v), AlertKind::VenueError));
        assert_eq!(see_latency(&mut r, v, Some(350.0), 200), None);
        assert_eq!(see_latency(&mut r, v, Some(190.0), 205), None, "not clearly gone");
        assert_eq!(see_latency(&mut r, v, Some(350.0), 300), None);
        assert_eq!(see_latency(&mut r, v, Some(50.0), 305), None);
        assert_eq!(see_latency(&mut r, v, Some(350.0), 310), None);
        assert!(see_latency(&mut r, v, Some(350.0), 370).is_some(), "again after it was gone");
        assert_eq!(see_latency(&mut r, Venue::Kraken, Some(350.0), 370), None, "each venue on its own");
    }

    #[test]
    fn latency_that_is_missing_or_briefly_high_is_silent() {
        let mut r = rules();
        let v = Venue::Kraken;
        assert_eq!(see_latency(&mut r, v, None, 0), None);
        assert_eq!(see_latency(&mut r, v, Some(0.0), 100), None, "no sample yet");
        assert_eq!(see_latency(&mut r, v, Some(350.0), 200), None);
        assert_eq!(see_latency(&mut r, v, None, 230), None);
        // The gap restarts the 60 s: nobody knows what was in between.
        assert_eq!(see_latency(&mut r, v, Some(350.0), 261), None);
        assert_eq!(see_latency(&mut r, v, Some(100.0), 300), None);
        assert_eq!(see_latency(&mut r, v, Some(350.0), 330), None);
        let mut off = with(AlertsConfig { venue_latency_ms: 0.0, ..cfg() });
        assert_eq!(see_latency(&mut off, v, Some(9_000.0), 0), None);
        assert_eq!(see_latency(&mut off, v, Some(9_000.0), 600), None, "0 switches the rule off");
    }

    #[test]
    fn latency_of_the_paper_model_says_nothing() {
        let mut r = TradingAlerts::new(cfg(), 300.0, false);
        for secs in [0, 60, 600] {
            assert_eq!(see_latency(&mut r, Venue::Binance, Some(9_000.0), secs), None);
        }
    }

    #[test]
    fn no_fills_for_long_is_told_once_until_a_fill() {
        let mut r = rules();
        assert_eq!(quoting(&mut r, 0, 1_795), Vec::<i64>::new());
        let alert = r.observe(true, Input::Quote, at(1_800)).expect("30 min of quoting without a fill");
        assert!(alert.message.contains("30 min"), "{}", alert.message);
        assert_eq!(alert.severity, AlertSeverity::Warning);
        assert_eq!(quoting(&mut r, 1_805, 9_000), Vec::<i64>::new(), "once");
        assert_eq!(r.observe(true, Input::Fill, at(9_000)), None);
        assert_eq!(quoting(&mut r, 9_005, 12_600), vec![10_800], "again 30 min after the fill");
        let mut off = with(AlertsConfig { no_fill_mins: 0, ..cfg() });
        assert_eq!(quoting(&mut off, 0, 9_000), Vec::<i64>::new(), "0 switches the rule off");
    }

    #[test]
    fn the_no_fill_clock_stands_while_the_bot_does_not_quote() {
        let mut r = rules();
        // Never quoted (no data yet): hours may pass.
        let idle = position(0.0);
        assert_eq!(r.observe(true, Input::Position(&idle), at(0)), None);
        assert_eq!(r.observe(true, Input::Position(&idle), at(7_200)), None);
        assert_eq!(quoting(&mut r, 7_200, 8_400), Vec::<i64>::new(), "20 min");
        // Stale for two hours: no quote, so no time counts.
        assert_eq!(quoting(&mut r, 15_600, 16_195), Vec::<i64>::new(), "29 min 55 s");
        assert_eq!(quoting(&mut r, 16_200, 16_200), vec![16_200], "20 + 10 min of quoting");
    }

    #[test]
    fn a_bot_that_does_not_trade_raises_nothing() {
        let mut r = rules();
        assert_eq!(quoting(&mut r, 0, 1_200), Vec::<i64>::new());
        let pos = position(99.0);
        let loss = pnl(Some(dec!(-299)));
        for secs in [1_205, 1_300, 9_000] {
            let slow = health(Venue::Binance, Some(900.0), secs);
            for input in [Input::Position(&pos), Input::PnL(&loss), Input::Health(&slow), Input::Fill, Input::Quote] {
                assert_eq!(r.observe(false, input, at(secs)), None, "{input:?}");
            }
        }
        // Resumed: what still holds is told again, and the no-fills clock
        // starts at the resume.
        assert!(r.observe(true, Input::Position(&pos), at(9_005)).is_some());
        assert_eq!(quoting(&mut r, 9_005, 12_600), vec![10_805]);
    }

    /// Sends a position at 90 % and returns what the task says about it.
    async fn told(bus: &Bus, alerts: &mut tokio::sync::broadcast::Receiver<Alert>) -> Option<Alert> {
        let _ = bus.position_tx.send(position(90.0));
        next(alerts).await
    }

    async fn next(alerts: &mut tokio::sync::broadcast::Receiver<Alert>) -> Option<Alert> {
        tokio::time::timeout(Duration::from_millis(500), alerts.recv()).await.ok().and_then(Result::ok)
    }

    #[tokio::test]
    async fn the_task_publishes_alerts_only_while_the_bot_runs() {
        let (bus, _orders, _fills) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let task = spawn(&bus, cfg(), 300.0, false, Utc::now);

        bus.set_run_mode(RunMode::Paused).await;
        assert_eq!(told(&bus, &mut alerts).await, None, "paused");
        bus.set_run_mode(RunMode::Running).await;
        bus.trigger_kill_switch();
        assert_eq!(told(&bus, &mut alerts).await, None, "killed");
        task.abort();

        let (bus, _orders, _fills) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let task = spawn(&bus, cfg(), 300.0, false, Utc::now);
        let alert = told(&bus, &mut alerts).await.expect("a running bot raises it");
        assert_eq!((alert.severity, alert.kind), (AlertSeverity::Warning, AlertKind::RiskWarning));
        task.abort();
    }

    /// 5 s later on every call.
    fn stepping() -> DateTime<Utc> {
        static SECS: AtomicI64 = AtomicI64::new(0);
        at(SECS.fetch_add(5, Ordering::Relaxed))
    }

    #[tokio::test]
    async fn the_task_reads_quotes_and_fills_from_the_bus() {
        let (bus, _orders, _fills) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let task = spawn(&bus, AlertsConfig { no_fill_mins: 1, ..cfg() }, 300.0, false, stepping);
        let quote = Quote {
            venue: Venue::Binance,
            bid: dec!(100),
            ask: dec!(101),
            bid_size: dec!(1),
            ask_size: dec!(1),
            skew_bps: 0.0,
            timestamp: at(0),
        };
        let quote_for = |secs: usize| {
            (0..=secs / 5).for_each(|_| drop(bus.quote_tx.send(quote.clone())));
        };

        quote_for(55);
        assert_eq!(next(&mut alerts).await, None, "55 s of quoting");
        let _ = bus.fill_tx.send(Fill {
            fill_id: "f".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(1),
            price: dec!(100),
            fee: Decimal::ZERO,
            pnl: None,
            order_id: "o".to_string(),
            timestamp: at(0),
            mid_at_quote: None,
            mid_at_fill: None,
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        quote_for(30);
        assert_eq!(next(&mut alerts).await, None, "the fill restarted the minute");
        quote_for(40);
        let alert = next(&mut alerts).await.expect("a minute without a fill");
        assert!(alert.message.starts_with("no fills"), "{}", alert.message);
        task.abort();
    }
}
