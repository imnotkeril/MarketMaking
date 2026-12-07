//! Risk Manager (§8): owns the [`PositionTracker`] and [`PnLAccount`], runs
//! pre-trade checks (§8.1) on every [`OrderCmd`] from the Quoting engine
//! before forwarding to the Router, and updates position/P&L on every
//! [`Fill`].
//!
//! Sits in the Quoting -> Risk -> Router chain (ADR-003): consumes
//! `order_cmd` `mpsc`, re-publishes approved commands on a second `mpsc` to
//! the router. Also subscribes to `fill_tx` to keep position/P&L current,
//! and publishes [`PositionState`]/[`PnLState`] on their broadcast
//! channels.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use shared_core::types::{BotError, Fill, OrderCmd, PositionState, Side, Venue, VenueStatus};
use tracing::{error, warn};

use super::kill_switch::KillSwitch;
use super::limits::{
    OrderCapInput, OrderCaps, DEFAULT_PRICE_COLLAR_BPS, PreTradeCheckInput, RiskLimits, RiskLimitsConfig,
};
use super::pnl::PnLAccount;
use super::position::PositionTracker;

/// Daily-loss / drawdown tracking state, updated as fills and mid-price
/// observations arrive.
pub struct DrawdownTracker {
    /// Equity at the start of the trading day (for daily-loss %).
    day_start_equity: Decimal,
    /// Peak equity observed so far (for drawdown %).
    peak_equity: Decimal,
    /// Drawdown fraction from the latest [`Self::update`] (for publishing).
    current: f64,
}

impl DrawdownTracker {
    #[must_use]
    pub fn new(starting_equity: Decimal) -> Self {
        Self {
            day_start_equity: starting_equity,
            peak_equity: starting_equity,
            current: 0.0,
        }
    }

    /// Updates the peak-equity high-water mark and returns the current
    /// drawdown as a fraction of peak (`0.0` if at or above peak).
    pub fn update(&mut self, current_equity: Decimal) -> f64 {
        if current_equity > self.peak_equity {
            self.peak_equity = current_equity;
        }
        self.current = if self.peak_equity.is_zero() {
            0.0
        } else {
            let drawdown = (self.peak_equity - current_equity) / self.peak_equity;
            shared_core::math::to_f64(drawdown.max(Decimal::ZERO))
        };
        self.current
    }

    /// Drawdown fraction computed by the latest [`Self::update`].
    #[must_use]
    pub fn current(&self) -> f64 {
        self.current
    }

    /// Returns `current_equity - day_start_equity` (daily P&L in USD).
    #[must_use]
    pub fn daily_pnl(&self, current_equity: Decimal) -> Decimal {
        current_equity - self.day_start_equity
    }

    /// Resets the day-start equity (called at UTC midnight rollover).
    pub fn reset_day(&mut self, current_equity: Decimal) {
        self.day_start_equity = current_equity;
    }

    /// Sets both baselines (restart restore, R-22).
    pub fn restore(&mut self, day_start_equity: Decimal, peak_equity: Decimal) {
        self.day_start_equity = day_start_equity;
        self.peak_equity = peak_equity;
    }
}

/// Persisted daily-loss / drawdown baselines for one symbol (R-22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskBaselines {
    /// UTC day `day_start_equity` belongs to.
    pub day: NaiveDate,
    /// Equity at the start of `day`: carried inventory marked at the first
    /// mark of the day (the midnight mark for a bot running at midnight).
    pub day_start_equity: Decimal,
    /// Drawdown high-water mark.
    pub peak_equity: Decimal,
    /// `capital_usd` the two equities were computed with.
    pub capital_usd: Decimal,
}

/// Risk Manager: owns position/P&L state and gates orders through the §8.1
/// pre-trade checks.
pub struct RiskManager {
    position: PositionTracker,
    pnl: PnLAccount,
    drawdown: DrawdownTracker,
    limits: RiskLimits,
    limits_cfg: RiskLimitsConfig,
    kill_switch: KillSwitch,
    /// Notional capital: equity = capital + cash + marked inventory.
    capital_usd: Decimal,
    /// Last positive mid seen, used to mark inventory when the caller has
    /// no book yet (mid 0) instead of valuing the inventory at zero.
    last_mid: Decimal,
    /// Resting orders the router placed and the venue acknowledged, across
    /// all venues: exposure that has not filled yet (H-B13).
    open_orders: Vec<OpenExposure>,
    /// Max distance of an order price from the mid, in basis points (H-B15).
    price_collar_bps: Decimal,
    /// Per-order size, open-order count and order-rate caps (R-26).
    order_caps: OrderCaps,
    /// Send times of the orders accepted per venue within the rate window.
    placed: HashMap<Venue, VecDeque<DateTime<Utc>>>,
    /// UTC clock (injectable for tests) and the UTC day the daily window belongs to.
    clock: Clock,
    day: NaiveDate,
    /// Set by [`Self::seed_carryover`] until the day start is known (R-22).
    pending_day_start: Option<PendingDayStart>,
}

/// Day start not fixed yet: the carried inventory, to be marked at the first
/// real mark, and a restored peak if one was stored.
#[derive(Debug, Clone, Copy)]
struct PendingDayStart {
    carry_usd: Decimal,
    carry_base: Decimal,
    peak: Option<Decimal>,
}

/// Source of the current UTC time.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// One resting order's remaining size, tracked for the position check.
struct OpenExposure {
    order_id: String,
    venue: Venue,
    side: Side,
    remaining: Decimal,
}

impl RiskManager {
    #[must_use]
    pub fn new(limits_cfg: RiskLimitsConfig, kill_switch: KillSwitch) -> Self {
        Self {
            // The base-unit position limit needs a mid; it is set on the first
            // observed price (see `observe_mid`), zero until then.
            position: PositionTracker::new(Decimal::ZERO),
            pnl: PnLAccount::new(),
            drawdown: DrawdownTracker::new(limits_cfg.capital_usd),
            limits: RiskLimits::new(limits_cfg),
            limits_cfg,
            kill_switch,
            capital_usd: limits_cfg.capital_usd,
            last_mid: Decimal::ZERO,
            open_orders: Vec::new(),
            price_collar_bps: DEFAULT_PRICE_COLLAR_BPS,
            order_caps: OrderCaps::unlimited(),
            placed: HashMap::new(),
            clock: Arc::new(Utc::now),
            day: Utc::now().date_naive(),
            pending_day_start: None,
        }
    }

    /// Replaces the UTC clock used for the day rollover (tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.day = clock().date_naive();
        self.clock = clock;
        self
    }

    /// UTC-midnight rollover (R-07): on the first event of a new UTC day the
    /// P&L account restarts and the day-start equity becomes the current
    /// equity, so yesterday's loss no longer counts against today's limit.
    /// Inventory carries over; the drawdown peak is not a daily figure.
    fn roll_day_if_needed(&mut self, mid: Decimal) {
        let today = (self.clock)().date_naive();
        if today != self.day {
            self.day = today;
            self.pnl = PnLAccount::new();
            let equity = self.equity(mid);
            self.drawdown.reset_day(equity);
        }
    }

    /// Daily P&L in USD against the day-start equity, marked at `mid`.
    #[must_use]
    pub fn daily_pnl(&self, mid: Decimal) -> Decimal {
        let equity = self.equity(mid);
        match &self.pending_day_start {
            // Day start not fixed yet: it is the carry at the same mark.
            Some(pending) => equity - self.carry_equity(pending, self.mark_price(mid)),
            None => self.drawdown.daily_pnl(equity),
        }
    }

    /// Sets the pre-trade price collar (`risk.price_collar_bps`).
    #[must_use]
    pub fn with_price_collar_bps(mut self, bps: Decimal) -> Self {
        self.price_collar_bps = bps;
        self
    }

    /// Sets the order-path caps (`risk.max_order_notional_pct`, open-order and
    /// order-rate limits).
    #[must_use]
    pub fn with_order_caps(mut self, caps: OrderCaps) -> Self {
        self.order_caps = caps;
        self
    }

    /// Ids of the orders tracked as resting on `venue` (the router's view, R-29).
    #[must_use]
    pub fn open_order_ids(&self, venue: Venue) -> HashSet<String> {
        self.open_orders.iter().filter(|o| o.venue == venue).map(|o| o.order_id.clone()).collect()
    }

    /// Order-path caps (R-26) for `place`. Does not record anything.
    fn check_caps(&mut self, place: &shared_core::types::PlaceOrderCmd) -> Result<(), BotError> {
        let now = (self.clock)();
        let window = chrono::Duration::from_std(self.order_caps.rate_window).unwrap_or(chrono::Duration::MAX);
        let sent = self.placed.entry(place.venue).or_default();
        while sent.front().is_some_and(|t| now - *t >= window) {
            sent.pop_front();
        }
        let input = OrderCapInput {
            capital_usd: self.capital_usd,
            notional_usd: place.price * place.size,
            open_on_venue: self.open_orders.iter().filter(|o| o.venue == place.venue).count(),
            open_total: self.open_orders.len(),
            placed_in_window: sent.len(),
        };
        self.order_caps.check(&input)
    }

    /// Price used to mark inventory: `mid` if known, else the last known
    /// mid, else the average entry (inventory at cost, no unrealized P&L).
    fn mark_price(&self, mid: Decimal) -> Decimal {
        if mid > Decimal::ZERO {
            mid
        } else if self.last_mid > Decimal::ZERO {
            self.last_mid
        } else {
            self.position.avg_entry()
        }
    }

    /// Records the latest valid mid and re-derives the base-unit position
    /// limit from it (`capital x max_position_pct / mid`).
    fn observe_mid(&mut self, mid: Decimal) {
        if mid > Decimal::ZERO {
            self.last_mid = mid;
            self.position.set_max_allowed(self.limits_cfg.max_position_base(mid));
        }
    }

    /// Records an approved order as resting (called by the router once the
    /// venue acknowledged it).
    pub fn track_open(&mut self, venue: Venue, side: Side, size: Decimal, order_id: &str) {
        self.open_orders.push(OpenExposure {
            order_id: order_id.to_string(),
            venue,
            side,
            remaining: size,
        });
    }

    /// Removes one resting order (Cancel).
    pub fn untrack_order(&mut self, order_id: &str) {
        self.open_orders.retain(|o| o.order_id != order_id);
    }

    /// Removes every resting order of `venue` (`CancelAllVenue`).
    pub fn untrack_all_on(&mut self, venue: Venue) {
        self.open_orders.retain(|o| o.venue != venue);
    }

    /// Signed total remaining size of resting orders on `side` (buys positive).
    fn open_signed(&self, side: Side) -> Decimal {
        self.open_orders
            .iter()
            .filter(|o| o.side == side)
            .map(|o| o.remaining)
            .sum::<Decimal>()
            * Decimal::from(side.sign())
    }

    /// Reduces the resting size of the order a fill belongs to.
    fn apply_fill_to_open(&mut self, fill: &Fill) {
        if let Some(o) = self.open_orders.iter_mut().find(|o| o.order_id == fill.order_id) {
            o.remaining -= fill.size;
        }
        self.open_orders.retain(|o| o.remaining > Decimal::ZERO);
    }

    /// Applies a fill: updates the FIFO position tracker and P&L account.
    /// `mid_at_fill` is the orderbook mid price at the time of the fill
    /// (for spread-capture attribution, §5.6).
    pub fn on_fill(&mut self, fill: &Fill, mid_at_fill: Decimal) {
        self.observe_mid(mid_at_fill);
        self.roll_day_if_needed(mid_at_fill);
        self.apply_fill_to_open(fill);
        let match_result = self.position.apply_fill(fill);
        self.pnl.on_fill(fill, match_result.realized_pnl, mid_at_fill);
    }

    /// Seeds position and FIFO lots from fills of earlier UTC days without
    /// touching the daily P&L window (H-B17). The day start is NOT the
    /// inventory's cost (R-22): it is the carried inventory marked at the
    /// first mark seen, unless [`Self::restore_baselines`] supplies today's.
    pub fn seed_carryover(&mut self, fills: &[Fill]) {
        for fill in fills {
            self.position.apply_fill(fill);
        }
        self.pending_day_start = Some(PendingDayStart {
            carry_usd: self.position.net_usd(),
            carry_base: self.position.net_base(),
            peak: None,
        });
    }

    /// The daily-loss / drawdown baselines to persist; `None` while the day
    /// start is still waiting for its first mark.
    #[must_use]
    pub fn baselines(&self) -> Option<RiskBaselines> {
        if self.pending_day_start.is_some() {
            return None;
        }
        Some(RiskBaselines {
            day: self.day,
            day_start_equity: self.drawdown.day_start_equity,
            peak_equity: self.drawdown.peak_equity,
            capital_usd: self.capital_usd,
        })
    }

    /// Restores persisted baselines (R-22), after [`Self::seed_carryover`]
    /// and before today's fills are replayed. A baseline for today restores
    /// both the day start and the peak; one from an earlier day only the
    /// peak (the day then starts at the first mark seen). Both are shifted by
    /// a changed `capital_usd`.
    pub fn restore_baselines(&mut self, stored: Option<&RiskBaselines>) {
        let Some(stored) = stored else {
            return;
        };
        let shift = self.capital_usd - stored.capital_usd;
        let peak = stored.peak_equity + shift;
        let today = (self.clock)().date_naive();
        if stored.day == today {
            self.pending_day_start = None;
            self.day = today;
            self.drawdown.restore(stored.day_start_equity + shift, peak);
        } else {
            let (carry_usd, carry_base) = (self.position.net_usd(), self.position.net_base());
            self.pending_day_start
                .get_or_insert(PendingDayStart { carry_usd, carry_base, peak: None })
                .peak = Some(peak);
        }
    }

    /// Equity of the carried inventory marked at `mark`: the day start.
    fn carry_equity(&self, pending: &PendingDayStart, mark: Decimal) -> Decimal {
        self.capital_usd + pending.carry_usd + pending.carry_base * mark
    }

    /// Fixes the pending day start at the first real mark `mid` (> 0).
    fn resolve_day_start(&mut self, mid: Decimal) {
        if let Some(pending) = self.pending_day_start.take() {
            let start = self.carry_equity(&pending, mid);
            let peak = pending.peak.map_or(start, |p| p.max(start));
            self.drawdown.restore(start, peak);
        }
    }

    /// Builds the current [`PositionState`] snapshot.
    #[must_use]
    pub fn position_snapshot(&self) -> PositionState {
        PositionState {
            drawdown_pct: self.drawdown.current(),
            ..self.position.snapshot(Utc::now())
        }
    }

    /// Builds the current [`shared_core::types::PnLState`] snapshot given
    /// the latest mid price.
    #[must_use]
    pub fn pnl_snapshot(&self, mid_price: Decimal) -> shared_core::types::PnLState {
        shared_core::types::PnLState {
            daily_pnl: Some(self.daily_pnl(mid_price)),
            ..self.pnl.snapshot(self.position.net_base(), self.position.avg_entry(), mid_price, Utc::now())
        }
    }

    /// Total account equity = `capital + net_usd + net_base * mark` (capital,
    /// cash, and mark-to-market inventory), used for daily-loss/drawdown
    /// checks. `mid_price <= 0` (book unknown) marks at the last known mid.
    #[must_use]
    pub fn equity(&self, mid_price: Decimal) -> Decimal {
        self.capital_usd + self.position.net_usd() + self.position.net_base() * self.mark_price(mid_price)
    }

    /// Updates the drawdown tracker's peak-equity high-water mark from the
    /// current mark-to-market equity and returns the current drawdown
    /// fraction.
    pub fn update_drawdown(&mut self, mid_price: Decimal) -> f64 {
        self.observe_mid(mid_price);
        if self.pending_day_start.is_some() {
            // No real mark yet: no baseline, no drawdown.
            if mid_price <= Decimal::ZERO {
                return self.drawdown.current();
            }
            self.resolve_day_start(mid_price);
        }
        self.roll_day_if_needed(mid_price);
        self.drawdown.update(self.equity(mid_price))
    }

    /// Runs the §8.1 pre-trade checks for a candidate [`OrderCmd`]. Only
    /// [`OrderCmd::Place`] is checked; `Cancel` and `CancelAllVenue` skip every
    /// check (position, loss, kill, stale, venue health) and always pass.
    ///
    /// `mid_price` is used for the daily-loss/drawdown equity calculation.
    /// `data_age_ms` and `venue_status` describe the venue this command
    /// targets.
    pub fn check_order(
        &mut self,
        cmd: &OrderCmd,
        mid_price: Decimal,
        data_age_ms: u64,
        venue_status: VenueStatus,
    ) -> Result<(), BotError> {
        self.check_order_with_book(cmd, mid_price, data_age_ms, venue_status, None)
    }

    /// Like [`Self::check_order`], with the targeted venue's
    /// `(best_bid, best_ask)` so post-only orders that would cross the touch
    /// are rejected.
    pub fn check_order_with_book(
        &mut self,
        cmd: &OrderCmd,
        mid_price: Decimal,
        data_age_ms: u64,
        venue_status: VenueStatus,
        touch: Option<(Decimal, Decimal)>,
    ) -> Result<(), BotError> {
        // Cancels reduce risk: never gate them (R-03). A stale or down venue is
        // exactly when resting orders must be pulled.
        let OrderCmd::Place(place) = cmd else {
            return Ok(());
        };
        let (order_size_base, venue) = (place.size * Decimal::from(place.side.sign()), place.venue);

        let drawdown_pct = self.update_drawdown(mid_price);
        let daily_pnl_usd = self.daily_pnl(mid_price);

        let input = PreTradeCheckInput {
            net_base: self.position.net_base(),
            order_size_base,
            open_same_side_base: self.open_signed(place.side),
            order_price: place.price,
            price_collar_bps: self.price_collar_bps,
            post_only: place.post_only,
            touch,
            mid_price,
            daily_pnl_usd,
            current_drawdown_pct: drawdown_pct,
            kill_switch_active: self.kill_switch.is_triggered(),
            data_age_ms,
            venue,
            venue_status,
        };

        let mut result = self.limits.check(&input);
        if result.is_ok() {
            result = self.check_caps(place);
            if result.is_ok() {
                let now = (self.clock)();
                self.placed.entry(venue).or_default().push_back(now);
            }
        }
        if let Err(ref err) = result {
            match err {
                BotError::KillSwitchActivated => {
                    warn!("order rejected: kill switch active");
                }
                BotError::RiskLimitBreached { limit, value, max } => {
                    error!(limit = %limit, value, max, "pre-trade check failed: risk limit breached");
                    // Daily loss / drawdown breaches trigger the kill switch
                    // (§8.3).
                    if limit == "daily_loss_pct" || limit == "max_drawdown_pct" {
                        self.kill_switch.trigger();
                    }
                }
                _ => {
                    warn!(error = %err, "pre-trade check failed");
                }
            }
        }
        result
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::{PlaceOrderCmd, Side, Venue};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use uuid::Uuid;

    fn limits_cfg() -> RiskLimitsConfig {
        RiskLimitsConfig {
            // 40% of $10k = $4000 = 2 base units at mid 2000; 2% = $200.
            capital_usd: dec!(10000),
            max_position_pct: dec!(0.40),
            daily_loss_pct: dec!(0.02),
            max_drawdown_pct: 0.20,
            stale_threshold_ms: 500,
        }
    }

    fn fill_at(side: Side, size: Decimal, price: Decimal) -> Fill {
        Fill {
            fill_id: "f".to_string(),
            venue: Venue::Binance,
            side,
            size,
            price,
            fee: dec!(0),
            pnl: None,
            order_id: "o".to_string(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        }
    }

    // ---- H-B9: spurious kills once fills flow ----

    #[test]
    fn small_mark_to_market_dip_is_not_a_drawdown_breach() {
        // Seen live: sold 0.455 ETH, equity +$0.1 then -$0.05 -> drawdown 8.24 -> KILL.
        let mut mgr = manager();
        mgr.on_fill(&fill_at(Side::Sell, dec!(0.455), dec!(1690.48)), dec!(1690));
        assert!(mgr.update_drawdown(dec!(1690.20)) < 0.001); // small profit: new peak
        let dd = mgr.update_drawdown(dec!(1690.80)); // small loss vs that peak
        assert!(dd < 0.001, "drawdown {dd} must be a fraction of capital, not of a $0.1 peak");
        let cmd = place_cmd_at(Side::Buy, dec!(0.1), dec!(1690.80));
        assert!(mgr.check_order(&cmd, dec!(1690.80), 100, VenueStatus::Connected).is_ok());
        assert!(!mgr.kill_switch.is_triggered());
    }

    #[test]
    fn unknown_mid_does_not_mark_inventory_at_zero() {
        // Seen live: restored long 0.02175 BTC, startup cancel checked with mid=0
        // -> equity = net_usd = -$1303 -> "daily loss" -> KILL at boot.
        let mut mgr = manager();
        mgr.on_fill(&fill_at(Side::Buy, dec!(0.02175), dec!(59900)), dec!(59900));
        let cancel = OrderCmd::CancelAllVenue(Venue::Binance);
        let _ = mgr.check_order(&cancel, Decimal::ZERO, u64::MAX, VenueStatus::Down);
        assert!(!mgr.kill_switch.is_triggered());
    }

    #[test]
    fn position_snapshot_carries_current_drawdown() {
        let mut mgr = manager();
        assert_eq!(mgr.position_snapshot().drawdown_pct, 0.0);
        // Short 1 ETH at 2000: mark 2000 -> equity 10000 (peak); mark 2100 -> equity 9900.
        mgr.on_fill(&fill_at(Side::Sell, dec!(1), dec!(2000)), dec!(2000));
        let _ = mgr.update_drawdown(dec!(2000));
        let dd = mgr.update_drawdown(dec!(2100));
        assert!((dd - 0.01).abs() < 1e-9, "dd {dd}");
        assert!((mgr.position_snapshot().drawdown_pct - dd).abs() < 1e-12);
        // Recovery above peak -> back to 0.
        let _ = mgr.update_drawdown(dec!(1900));
        assert_eq!(mgr.position_snapshot().drawdown_pct, 0.0);
    }

    // ---- H-B11: capital-relative limits derived from the live mid ----

    #[test]
    fn snapshot_max_allowed_is_zero_until_a_mid_is_seen_then_follows_it() {
        let mut mgr = manager(); // $4000 max position
        assert_eq!(mgr.position_snapshot().max_allowed_eth, Decimal::ZERO);
        let _ = mgr.update_drawdown(dec!(2000));
        assert_eq!(mgr.position_snapshot().max_allowed_eth, dec!(2));
        let _ = mgr.update_drawdown(dec!(4000));
        assert_eq!(mgr.position_snapshot().max_allowed_eth, dec!(1));
        // an unknown mid (0) keeps the last derived limit
        let _ = mgr.update_drawdown(Decimal::ZERO);
        assert_eq!(mgr.position_snapshot().max_allowed_eth, dec!(1));
    }

    #[test]
    fn same_capital_gives_equal_usd_position_limit_on_btc_and_eth() {
        let mut btc = manager();
        let mut eth = manager();
        let _ = btc.update_drawdown(dec!(60000));
        let _ = eth.update_drawdown(dec!(3000));
        let usd = |m: &RiskManager, mid: Decimal| (m.position_snapshot().max_allowed_eth * mid).round_dp(6);
        assert_eq!(usd(&btc, dec!(60000)), dec!(4000));
        assert_eq!(usd(&eth, dec!(3000)), dec!(4000));
    }

    #[test]
    fn utilization_uses_the_derived_base_limit() {
        let mut mgr = manager(); // limit 2 base at mid 2000
        mgr.on_fill(&fill_at(Side::Buy, dec!(1), dec!(2000)), dec!(2000));
        assert!((mgr.position_snapshot().utilization_pct - 50.0).abs() < 1e-9);
    }

    fn manager() -> RiskManager {
        RiskManager::new(limits_cfg(), KillSwitch::new(Arc::new(AtomicBool::new(false))))
    }

    // ---- H-B19: UTC-midnight rollover of the daily window (R-07) ----

    type TestClock = Arc<std::sync::Mutex<DateTime<Utc>>>;

    fn manager_with_clock() -> (RiskManager, TestClock) {
        let start = DateTime::parse_from_rfc3339("2026-11-20T23:30:00Z").unwrap().with_timezone(&Utc);
        let now: TestClock = Arc::new(std::sync::Mutex::new(start));
        let handle = Arc::clone(&now);
        let mgr = manager().with_clock(Arc::new(move || *handle.lock().unwrap()));
        (mgr, now)
    }

    fn advance(now: &TestClock, hours: i64) {
        let mut g = now.lock().unwrap();
        *g += chrono::Duration::hours(hours);
    }

    // ---- H-B21: risk baselines survive a restart (R-22) ----

    /// H-U1 limits: $10k capital, 3% daily loss ($300), 50% position, 20% DD.
    fn h_u1(now: &TestClock) -> RiskManager {
        let handle = Arc::clone(now);
        RiskManager::new(
            RiskLimitsConfig {
                capital_usd: dec!(10000),
                max_position_pct: dec!(0.50),
                daily_loss_pct: dec!(0.03),
                max_drawdown_pct: 0.20,
                stale_threshold_ms: 500,
            },
            KillSwitch::new(Arc::new(AtomicBool::new(false))),
        )
        .with_clock(Arc::new(move || *handle.lock().unwrap()))
    }

    fn clock_at(ts: &str) -> TestClock {
        Arc::new(std::sync::Mutex::new(DateTime::parse_from_rfc3339(ts).unwrap().with_timezone(&Utc)))
    }

    /// Continuous run: buy 2.5 @ `entry` yesterday, peak at `high`, close at
    /// `close`, roll over to today at `close`. Returns the live manager.
    fn run_through_midnight(now: &TestClock, entry: Decimal, high: Decimal, close: Decimal) -> RiskManager {
        let mut live = h_u1(now);
        live.on_fill(&fill_at(Side::Buy, dec!(2.5), entry), entry);
        let _ = live.update_drawdown(high);
        let _ = live.update_drawdown(close);
        advance(now, 2); // 01:30 today
        let _ = live.update_drawdown(close);
        live
    }

    /// Reviewer R-22 (a), inverted: carry bought @2000, midnight mark 1880,
    /// now 1870 = today's real move -25; a restart must not kill.
    #[test]
    fn should_keep_todays_daily_pnl_and_drawdown_when_restarted_mid_day() {
        let now = clock_at("2026-11-20T23:30:00Z");
        let mut live = run_through_midnight(&now, dec!(2000), dec!(2100), dec!(1880));
        let live_dd = live.update_drawdown(dec!(1870));
        assert_eq!(live.daily_pnl(dec!(1870)), dec!(-25));
        let saved = live.baselines().expect("baselines known after the rollover");

        let mut restarted = h_u1(&now);
        restarted.seed_carryover(&[fill_at(Side::Buy, dec!(2.5), dec!(2000))]);
        restarted.restore_baselines(Some(&saved));
        let cmd = place_cmd_at(Side::Sell, dec!(0.1), dec!(1870));
        assert!(restarted.check_order(&cmd, dec!(1870), 100, VenueStatus::Connected).is_ok());
        assert!(!restarted.kill_switch.is_triggered(), "no spurious kill at boot");
        assert_eq!(restarted.daily_pnl(dec!(1870)), dec!(-25), "same daily P&L as the continuous run");
        assert!((restarted.update_drawdown(dec!(1870)) - live_dd).abs() < 1e-12, "same drawdown (peak 2100 kept)");
    }

    /// Reviewer R-22 (b), inverted: carry bought @1800, yesterday's close 2000
    /// (that gain was yesterday's), now 1870 = today's real loss -325 > 300:
    /// a restart must still kill.
    #[test]
    fn should_kill_on_todays_real_loss_when_restarted_with_a_carried_gain() {
        let now = clock_at("2026-11-20T23:30:00Z");
        let live = run_through_midnight(&now, dec!(1800), dec!(2000), dec!(2000));
        let saved = live.baselines().expect("baselines");

        let mut restarted = h_u1(&now);
        restarted.seed_carryover(&[fill_at(Side::Buy, dec!(2.5), dec!(1800))]);
        restarted.restore_baselines(Some(&saved));
        let cmd = place_cmd_at(Side::Sell, dec!(0.1), dec!(1870));
        let res = restarted.check_order(&cmd, dec!(1870), 100, VenueStatus::Connected);
        assert!(matches!(res, Err(BotError::RiskLimitBreached { ref limit, .. }) if limit == "daily_loss_pct"), "{res:?}");
        assert!(restarted.kill_switch.is_triggered());
        assert_eq!(restarted.daily_pnl(dec!(1870)), dec!(-325));
    }

    /// No stored baseline for today (bot was down at midnight): the day starts
    /// at the first mark seen, never at the carry's cost.
    #[test]
    fn should_start_the_day_at_the_first_mark_when_no_baseline_is_stored() {
        let now = clock_at("2026-11-21T09:00:00Z");
        let mut restarted = h_u1(&now);
        restarted.seed_carryover(&[fill_at(Side::Buy, dec!(2.5), dec!(2000))]);
        restarted.restore_baselines(None);
        let cmd = place_cmd_at(Side::Sell, dec!(0.1), dec!(1870));
        assert!(restarted.check_order(&cmd, dec!(1870), 100, VenueStatus::Connected).is_ok());
        assert!(!restarted.kill_switch.is_triggered());
        assert_eq!(restarted.daily_pnl(dec!(1870)), Decimal::ZERO);
        assert_eq!(restarted.daily_pnl(dec!(1860)), dec!(-25), "moves after the start count");
    }

    /// A baseline from an earlier day keeps its peak; the day start is lazy.
    #[test]
    fn should_keep_the_peak_but_not_the_day_start_of_an_older_baseline() {
        let now = clock_at("2026-11-21T09:00:00Z");
        let old = RiskBaselines {
            day: NaiveDate::from_ymd_opt(2026, 11, 19).unwrap(),
            day_start_equity: dec!(9000),
            peak_equity: dec!(11000),
            capital_usd: dec!(10000),
        };
        let mut restarted = h_u1(&now);
        restarted.seed_carryover(&[fill_at(Side::Buy, dec!(2.5), dec!(2000))]);
        restarted.restore_baselines(Some(&old));
        let dd = restarted.update_drawdown(dec!(2000)); // equity 10000 vs peak 11000
        assert!((dd - 1.0 / 11.0).abs() < 1e-9, "{dd}");
        assert_eq!(restarted.daily_pnl(dec!(2000)), Decimal::ZERO);
        let saved = restarted.baselines().expect("known once the day started");
        assert_eq!(saved.day, NaiveDate::from_ymd_opt(2026, 11, 21).unwrap());
        assert_eq!(saved.day_start_equity, dec!(10000));
        assert_eq!(saved.peak_equity, dec!(11000));
    }

    /// Equity is capital-based: a changed `capital_usd` shifts stored
    /// baselines by the difference instead of booking it as P&L.
    #[test]
    fn should_shift_baselines_by_the_capital_change() {
        let now = clock_at("2026-11-21T09:00:00Z");
        // Flat book; today it had lost 100 from a 9100 start, peak 9200 (capital 9000).
        let stored = RiskBaselines {
            day: NaiveDate::from_ymd_opt(2026, 11, 21).unwrap(),
            day_start_equity: dec!(9100),
            peak_equity: dec!(9200),
            capital_usd: dec!(9000),
        };
        let mut restarted = h_u1(&now); // capital 10000, flat
        restarted.restore_baselines(Some(&stored));
        assert_eq!(restarted.daily_pnl(dec!(2000)), dec!(-100));
        let dd = restarted.update_drawdown(dec!(2000));
        assert!((dd - 200.0 / 10200.0).abs() < 1e-9, "{dd}");
    }

    #[test]
    fn should_not_count_day_one_loss_on_day_two() {
        // Limit: 2% of 10k = $200. Day 1: long 1 @ 2000 marked at 1850 = -150.
        let (mut mgr, now) = manager_with_clock();
        mgr.on_fill(&fill_at(Side::Buy, dec!(1), dec!(2000)), dec!(2000));
        let _ = mgr.update_drawdown(dec!(1850));
        assert_eq!(mgr.daily_pnl(dec!(1850)), dec!(-150));

        // Next UTC day: first tick re-bases the window at 1850, then -100 more.
        advance(&now, 2);
        let _ = mgr.update_drawdown(dec!(1850));
        assert_eq!(mgr.daily_pnl(dec!(1850)), Decimal::ZERO);
        let cmd = place_cmd_at(Side::Sell, dec!(0.1), dec!(1750));
        assert!(
            mgr.check_order(&cmd, dec!(1750), 100, VenueStatus::Connected).is_ok(),
            "day-2 loss of 100 is under the 200 limit"
        );
        assert_eq!(mgr.daily_pnl(dec!(1750)), dec!(-100));
    }

    #[test]
    fn should_still_reject_cumulative_loss_within_the_same_day() {
        // Same moves without a day change: -150 then -100 more = -250 > 200.
        let (mut mgr, _now) = manager_with_clock();
        mgr.on_fill(&fill_at(Side::Buy, dec!(1), dec!(2000)), dec!(2000));
        let _ = mgr.update_drawdown(dec!(1850));
        let cmd = place_cmd_at(Side::Sell, dec!(0.1), dec!(1750));
        let err = mgr.check_order(&cmd, dec!(1750), 100, VenueStatus::Connected).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "daily_loss_pct"));
    }

    #[test]
    fn should_reset_published_pnl_window_at_rollover() {
        let (mut mgr, now) = manager_with_clock();
        mgr.on_fill(&Fill { fee: dec!(2), ..fill_at(Side::Buy, dec!(1), dec!(2000)) }, dec!(2000));
        mgr.on_fill(&fill_at(Side::Sell, dec!(1), dec!(1990)), dec!(1990));
        assert_eq!(mgr.pnl_snapshot(dec!(1990)).realized, dec!(-10));
        advance(&now, 2);
        let _ = mgr.update_drawdown(dec!(1990));
        let pnl = mgr.pnl_snapshot(dec!(1990));
        assert_eq!(pnl.realized, Decimal::ZERO);
        assert_eq!(pnl.fees_paid, Decimal::ZERO);
        // Position survives the rollover.
        mgr.on_fill(&fill_at(Side::Buy, dec!(1), dec!(1990)), dec!(1990));
        assert_eq!(mgr.position_snapshot().net_eth, dec!(1));
    }

    #[test]
    fn should_publish_the_daily_window_pnl_not_the_run_pnl() {
        let (mut mgr, now) = manager_with_clock();
        mgr.on_fill(&Fill { fee: dec!(2), ..fill_at(Side::Buy, dec!(1), dec!(2000)) }, dec!(2000));
        let pnl = mgr.pnl_snapshot(dec!(1990));
        // -10 mark-to-market and -2 fee against the day-start equity.
        assert_eq!(pnl.daily_pnl, Some(dec!(-12)));
        assert_eq!(pnl.daily_pnl, Some(mgr.daily_pnl(dec!(1990))));
        advance(&now, 2);
        let _ = mgr.update_drawdown(dec!(1990));
        let pnl = mgr.pnl_snapshot(dec!(1980));
        // New day: the window restarts at the carried equity, the run P&L does not.
        assert_eq!(pnl.daily_pnl, Some(mgr.daily_pnl(dec!(1980))));
        assert_ne!(pnl.daily_pnl, Some(pnl.net));
    }

    #[test]
    fn should_attribute_the_fill_that_crosses_midnight_to_the_new_day() {
        let (mut mgr, now) = manager_with_clock();
        mgr.on_fill(&fill_at(Side::Buy, dec!(2), dec!(2000)), dec!(2000));
        mgr.on_fill(&fill_at(Side::Sell, dec!(1), dec!(1950)), dec!(1950)); // day 1: -50
        assert_eq!(mgr.pnl_snapshot(dec!(1950)).realized, dec!(-50));
        advance(&now, 2);
        // First event of day 2 closes the other lot at a loss of 30.
        mgr.on_fill(&fill_at(Side::Sell, dec!(1), dec!(1970)), dec!(1970));
        assert_eq!(mgr.pnl_snapshot(dec!(1970)).realized, dec!(-30));
    }

    fn place_cmd(side: Side, size: Decimal) -> OrderCmd {
        place_cmd_at(side, size, dec!(2000))
    }

    fn place_cmd_at(side: Side, size: Decimal, price: Decimal) -> OrderCmd {
        OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue: Venue::Binance,
            side,
            price,
            size,
            post_only: true,
            mid_at_quote: None,
        })
    }

    #[test]
    fn approves_order_within_limits() {
        let mut mgr = manager();
        let cmd = place_cmd(Side::Buy, dec!(0.5));
        assert!(mgr
            .check_order(&cmd, dec!(2000), 100, VenueStatus::Connected)
            .is_ok());
    }

    #[test]
    fn rejects_order_exceeding_position_limit() {
        let mut mgr = manager();
        let cmd = place_cmd(Side::Buy, dec!(3));
        let err = mgr
            .check_order(&cmd, dec!(2000), 100, VenueStatus::Connected)
            .unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "max_position_pct"));
    }

    #[test]
    fn rejects_order_when_kill_switch_active() {
        let mut mgr = manager();
        mgr.kill_switch.trigger();
        let cmd = place_cmd(Side::Buy, dec!(0.1));
        let err = mgr
            .check_order(&cmd, dec!(2000), 100, VenueStatus::Connected)
            .unwrap_err();
        assert!(matches!(err, BotError::KillSwitchActivated));
    }

    #[test]
    fn rejects_order_on_stale_data() {
        let mut mgr = manager();
        let cmd = place_cmd(Side::Buy, dec!(0.1));
        let err = mgr
            .check_order(&cmd, dec!(2000), 1000, VenueStatus::Connected)
            .unwrap_err();
        assert!(matches!(err, BotError::StaleData { .. }));
    }

    #[test]
    fn cancel_commands_skip_position_check() {
        let mut mgr = manager();
        // Push position to the limit first.
        mgr.position = PositionTracker::new(dec!(2));
        mgr.observe_mid(dec!(2000));
        let cmd = OrderCmd::Cancel(shared_core::types::CancelOrderCmd {
            venue: Venue::Binance,
            order_id: "abc".to_string(),
        });
        assert!(mgr
            .check_order(&cmd, dec!(2000), 100, VenueStatus::Connected)
            .is_ok());
    }

    #[test]
    fn cancels_skip_every_pre_trade_check() {
        // H-B14: never gate a risk-reducing action (R-03).
        let mut mgr = manager();
        mgr.kill_switch.trigger();
        let cancel_all = OrderCmd::CancelAllVenue(Venue::Kraken);
        let cancel = OrderCmd::Cancel(shared_core::types::CancelOrderCmd {
            venue: Venue::Kraken,
            order_id: "abc".to_string(),
        });
        for cmd in [&cancel_all, &cancel] {
            // stale data, venue down, kill switch active, no mid at all
            assert!(mgr.check_order(cmd, Decimal::ZERO, 60_000, VenueStatus::Down).is_ok());
            assert!(mgr.check_order(cmd, dec!(2000), 600, VenueStatus::Degraded).is_ok());
        }
        // even deep in a loss: the cancel goes through (the kill is raised by the Place path / publisher)
        let mut lossy = manager();
        lossy.on_fill(&fill_at(Side::Buy, dec!(1), dec!(2000)), dec!(2000));
        assert!(lossy.check_order(&cancel_all, dec!(1000), 100, VenueStatus::Connected).is_ok());
    }

    #[test]
    fn on_fill_updates_position_and_pnl() {
        let mut mgr = manager();
        let fill = Fill {
            fill_id: "f1".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(1),
            price: dec!(2000),
            fee: dec!(0),
            pnl: None,
            order_id: "o1".to_string(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        };
        mgr.on_fill(&fill, dec!(2000));
        let snap = mgr.position_snapshot();
        assert_eq!(snap.net_eth, dec!(1));
    }

    // ---- H-B13 regression tests (from the H-R1 review, assertions inverted) ----

    mod adv_review {
        use super::*;

        /// H-U1 defaults: $10k capital, 50% max position -> 2.5 base at mid 2000.
        fn h_u1_manager() -> RiskManager {
            RiskManager::new(
                RiskLimitsConfig {
                    capital_usd: dec!(10000),
                    max_position_pct: dec!(0.50),
                    daily_loss_pct: dec!(0.03),
                    max_drawdown_pct: 0.20,
                    stale_threshold_ms: 500,
                },
                KillSwitch::new(Arc::new(AtomicBool::new(false))),
            )
        }

        fn place(venue: Venue, side: Side, size: Decimal, price: Decimal) -> (OrderCmd, PlaceOrderCmd) {
            let p = PlaceOrderCmd {
                client_order_id: Uuid::new_v4(),
                venue,
                side,
                price,
                size,
                post_only: true,
                mid_at_quote: None,
            };
            (OrderCmd::Place(p.clone()), p)
        }

        /// Check a Place and, if approved, register it as resting (what the router does).
        fn submit(mgr: &mut RiskManager, venue: Venue, side: Side, size: Decimal, mid: Decimal, id: &str) -> bool {
            let (cmd, p) = place(venue, side, size, mid);
            if mgr.check_order(&cmd, mid, 100, VenueStatus::Connected).is_ok() {
                mgr.track_open(p.venue, p.side, p.size, id);
                true
            } else {
                false
            }
        }

        fn fill(id: &str, venue: Venue, side: Side, size: Decimal) -> Fill {
            Fill {
                order_id: id.to_string(),
                venue,
                ..fill_at(side, size, dec!(2000))
            }
        }

        #[test]
        fn adv_three_venue_bids_cannot_fill_past_the_limit() {
            let mut mgr = h_u1_manager();
            mgr.on_fill(&fill_at(Side::Buy, dec!(2.3), dec!(2000)), dec!(2000)); // net 2.3, max 2.5
            assert!(submit(&mut mgr, Venue::Binance, Side::Buy, dec!(0.2), dec!(2000), "b"));
            assert!(
                !submit(&mut mgr, Venue::Coinbase, Side::Buy, dec!(0.2), dec!(2000), "c"),
                "2.3 + 0.2 resting + 0.2 > 2.5"
            );
            assert!(!submit(&mut mgr, Venue::Kraken, Side::Buy, dec!(0.2), dec!(2000), "k"));
            mgr.on_fill(&fill("b", Venue::Binance, Side::Buy, dec!(0.2)), dec!(2000));
            assert_eq!(mgr.position_snapshot().net_eth, dec!(2.5));
        }

        #[test]
        fn cancelled_or_filled_orders_free_their_room() {
            let mut mgr = h_u1_manager();
            assert!(submit(&mut mgr, Venue::Binance, Side::Buy, dec!(2.5), dec!(2000), "a"));
            assert!(!submit(&mut mgr, Venue::Coinbase, Side::Buy, dec!(0.1), dec!(2000), "b"));
            mgr.untrack_all_on(Venue::Binance); // CancelAllVenue
            assert!(submit(&mut mgr, Venue::Coinbase, Side::Buy, dec!(0.1), dec!(2000), "b"));
            mgr.untrack_order("b"); // Cancel
            assert!(submit(&mut mgr, Venue::Kraken, Side::Buy, dec!(2.5), dec!(2000), "c"));
            // a partial fill frees only the filled part of the resting size
            mgr.on_fill(&fill("c", Venue::Kraken, Side::Buy, dec!(1)), dec!(2000));
            assert_eq!(mgr.position_snapshot().net_eth, dec!(1));
            assert!(submit(&mut mgr, Venue::Binance, Side::Sell, dec!(1), dec!(2000), "d"));
            assert!(
                !submit(&mut mgr, Venue::Binance, Side::Buy, dec!(0.1), dec!(2000), "e"),
                "net 1 + 1.5 resting bids = 2.5"
            );
        }

        #[test]
        fn adv_mid_jump_still_places_the_reducing_side() {
            let mut mgr = h_u1_manager();
            mgr.on_fill(&fill_at(Side::Buy, dec!(2.5), dec!(2000)), dec!(2000)); // long at the limit
            // mid +20%: limit 5000/2400 = 2.083 < net 2.5
            assert!(submit(&mut mgr, Venue::Binance, Side::Sell, dec!(0.25), dec!(2400), "s"));
            assert!(
                !submit(&mut mgr, Venue::Binance, Side::Buy, dec!(0.05), dec!(2400), "x"),
                "adding exposure over the limit stays refused"
            );
        }

        #[test]
        fn adv_over_limit_after_fills_still_places_the_reducing_side() {
            let mut mgr = h_u1_manager();
            mgr.on_fill(&fill_at(Side::Buy, dec!(2.9), dec!(2000)), dec!(2000)); // 116% of 2.5
            assert!(submit(&mut mgr, Venue::Binance, Side::Sell, dec!(0.25), dec!(2000), "s"));
        }

        /// Tiny xorshift so the property test is reproducible without a new dependency.
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0
            }
            fn below(&mut self, n: u64) -> u64 {
                self.next() % n
            }
        }

        #[test]
        fn property_random_three_venue_interleavings_never_exceed_the_limit() {
            let venues = [Venue::Binance, Venue::Coinbase, Venue::Kraken];
            for seed in 1..=40_u64 {
                let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                let mut mgr = h_u1_manager();
                let max = dec!(2.5);
                // what the venues hold: (id, venue, side, remaining)
                let mut open: Vec<(String, Venue, Side, Decimal)> = Vec::new();
                for step in 0..400 {
                    match rng.below(10) {
                        0..=4 => {
                            let venue = venues[rng.below(3) as usize];
                            let side = if rng.below(2) == 0 { Side::Buy } else { Side::Sell };
                            let size = Decimal::new(i64::try_from(5 + rng.below(60)).unwrap(), 2); // 0.05..0.64
                            let id = format!("{seed}-{step}");
                            if submit(&mut mgr, venue, side, size, dec!(2000), &id) {
                                open.push((id, venue, side, size));
                            }
                        }
                        5..=7 if !open.is_empty() => {
                            let i = rng.below(open.len() as u64) as usize;
                            let (id, venue, side, remaining) = open[i].clone();
                            let part = if rng.below(2) == 0 {
                                remaining
                            } else {
                                (remaining / dec!(2)).round_dp(2).max(dec!(0.01)).min(remaining)
                            };
                            mgr.on_fill(&fill(&id, venue, side, part), dec!(2000));
                            if part == remaining {
                                open.remove(i);
                            } else {
                                open[i].3 -= part;
                            }
                        }
                        8 if !open.is_empty() => {
                            let i = rng.below(open.len() as u64) as usize;
                            let (id, ..) = open.remove(i);
                            mgr.untrack_order(&id);
                        }
                        _ => {
                            let venue = venues[rng.below(3) as usize];
                            open.retain(|o| o.1 != venue);
                            mgr.untrack_all_on(venue);
                        }
                    }
                    let net = mgr.position_snapshot().net_eth;
                    let buys: Decimal = open.iter().filter(|o| o.2 == Side::Buy).map(|o| o.3).sum();
                    let sells: Decimal = open.iter().filter(|o| o.2 == Side::Sell).map(|o| o.3).sum();
                    assert!(net.abs() <= max, "seed {seed} step {step}: net {net} over {max}");
                    assert!(net + buys <= max, "seed {seed} step {step}: net {net} + open buys {buys} could fill past {max}");
                    assert!(
                        net - sells >= -max,
                        "seed {seed} step {step}: net {net} - open sells {sells} could fill past -{max}"
                    );
                }
            }
        }
    }

    #[test]
    fn daily_loss_breach_triggers_kill_switch() {
        let mut mgr = manager();
        // Simulate a large loss by directly crediting a big sell at a much
        // lower price after buying high (manufactures negative equity).
        let buy = Fill {
            fill_id: "f1".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(1),
            price: dec!(2000),
            fee: dec!(0),
            pnl: None,
            order_id: "o1".to_string(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        };
        mgr.on_fill(&buy, dec!(2000));
        // net_usd = -2000, net_base = 1. At mid=1000, equity = 10000 - 2000 + 1000 = 9000
        // daily_pnl = equity - day_start_equity(10000) = -1000, breaches -200 limit.
        let cmd = place_cmd_at(Side::Buy, dec!(0.01), dec!(1000));
        let result = mgr.check_order(&cmd, dec!(1000), 100, VenueStatus::Connected);
        assert!(result.is_err());
        assert!(mgr.kill_switch.is_triggered());
    }
}

/// R-26 caps wired into the pre-trade check, with the router-visible open set.
#[cfg(test)]
mod order_cap_tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::PlaceOrderCmd;
    use std::sync::atomic::AtomicBool;
    use uuid::Uuid;

    type TestClock = Arc<std::sync::Mutex<DateTime<Utc>>>;

    fn caps() -> OrderCaps {
        OrderCaps {
            max_order_notional_pct: dec!(0.10),
            max_open_orders_per_venue: 2,
            max_open_orders_total: 3,
            max_orders_per_window: 3,
            rate_window: std::time::Duration::from_secs(10),
        }
    }

    fn manager(clock: &TestClock) -> RiskManager {
        let handle = Arc::clone(clock);
        RiskManager::new(
            RiskLimitsConfig {
                capital_usd: dec!(10000),
                max_position_pct: dec!(0.50),
                daily_loss_pct: dec!(0.03),
                max_drawdown_pct: 0.20,
                stale_threshold_ms: 500,
            },
            KillSwitch::new(Arc::new(AtomicBool::new(false))),
        )
        .with_clock(Arc::new(move || *handle.lock().unwrap()))
        .with_order_caps(caps())
    }

    fn clock() -> TestClock {
        Arc::new(std::sync::Mutex::new(
            DateTime::parse_from_rfc3339("2026-11-20T12:00:00Z").unwrap().with_timezone(&Utc),
        ))
    }

    fn place(venue: Venue, side: Side, size: Decimal) -> OrderCmd {
        OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue,
            side,
            price: dec!(2000),
            size,
            post_only: true,
            mid_at_quote: None,
        })
    }

    fn check(m: &mut RiskManager, cmd: &OrderCmd) -> Result<(), BotError> {
        m.check_order(cmd, dec!(2000), 10, VenueStatus::Connected)
    }

    fn limit(r: Result<(), BotError>) -> Option<String> {
        match r {
            Err(BotError::RiskLimitBreached { limit, .. }) => Some(limit),
            _ => None,
        }
    }

    #[test]
    fn should_reject_an_order_above_the_per_order_notional_cap() {
        let c = clock();
        let mut m = manager(&c);
        // $1000 cap: 0.5 x 2000 = $1000 passes, 0.51 x 2000 = $1020 does not.
        assert!(check(&mut m, &place(Venue::Binance, Side::Buy, dec!(0.5))).is_ok());
        let r = check(&mut m, &place(Venue::Binance, Side::Buy, dec!(0.51)));
        assert_eq!(limit(r).as_deref(), Some("max_order_notional"));
    }

    #[test]
    fn should_reject_an_order_when_the_venue_already_holds_the_cap_of_open_orders() {
        let c = clock();
        let mut m = manager(&c);
        m.track_open(Venue::Binance, Side::Buy, dec!(0.1), "a");
        m.track_open(Venue::Binance, Side::Sell, dec!(0.1), "b");
        let r = check(&mut m, &place(Venue::Binance, Side::Buy, dec!(0.1)));
        assert_eq!(limit(r).as_deref(), Some("max_open_orders_per_venue"));
        // Another venue still has room.
        assert!(check(&mut m, &place(Venue::Kraken, Side::Buy, dec!(0.1))).is_ok());
    }

    #[test]
    fn should_reject_an_order_when_all_venues_hold_the_total_cap_of_open_orders() {
        let c = clock();
        let mut m = manager(&c);
        m.track_open(Venue::Binance, Side::Buy, dec!(0.1), "a");
        m.track_open(Venue::Coinbase, Side::Buy, dec!(0.1), "b");
        m.track_open(Venue::Kraken, Side::Buy, dec!(0.1), "c");
        let r = check(&mut m, &place(Venue::Kraken, Side::Sell, dec!(0.1)));
        assert_eq!(limit(r).as_deref(), Some("max_open_orders_total"));
    }

    #[test]
    fn should_throttle_orders_per_venue_and_recover_when_the_window_passes() {
        let c = clock();
        let mut m = manager(&c);
        for _ in 0..3 {
            assert!(check(&mut m, &place(Venue::Binance, Side::Buy, dec!(0.1))).is_ok());
        }
        let r = check(&mut m, &place(Venue::Binance, Side::Buy, dec!(0.1)));
        assert_eq!(limit(r).as_deref(), Some("max_orders_per_window"));
        // The budget is per venue.
        assert!(check(&mut m, &place(Venue::Coinbase, Side::Buy, dec!(0.1))).is_ok());
        // A rejected order does not use budget; once the window passes it is free again.
        *c.lock().unwrap() += chrono::Duration::seconds(11);
        assert!(check(&mut m, &place(Venue::Binance, Side::Buy, dec!(0.1))).is_ok());
    }

    #[test]
    fn should_report_tracked_order_ids_per_venue() {
        let c = clock();
        let mut m = manager(&c);
        m.track_open(Venue::Binance, Side::Buy, dec!(0.1), "a");
        m.track_open(Venue::Kraken, Side::Sell, dec!(0.1), "b");
        assert_eq!(m.open_order_ids(Venue::Binance), ["a".to_string()].into_iter().collect());
        m.untrack_all_on(Venue::Binance);
        assert!(m.open_order_ids(Venue::Binance).is_empty());
    }
}
