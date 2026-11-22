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

use chrono::Utc;
use rust_decimal::Decimal;
use shared_core::types::{BotError, Fill, OrderCmd, PositionState, VenueStatus};
use tracing::{error, warn};

use super::kill_switch::KillSwitch;
use super::limits::{PreTradeCheckInput, RiskLimits, RiskLimitsConfig};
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
        }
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

    /// Applies a fill: updates the FIFO position tracker and P&L account.
    /// `mid_at_fill` is the orderbook mid price at the time of the fill
    /// (for spread-capture attribution, §5.6).
    pub fn on_fill(&mut self, fill: &Fill, mid_at_fill: Decimal) {
        self.observe_mid(mid_at_fill);
        let match_result = self.position.apply_fill(fill);
        self.pnl.on_fill(fill, match_result.realized_pnl, mid_at_fill);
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
        self.pnl
            .snapshot(self.position.net_base(), self.position.avg_entry(), mid_price, Utc::now())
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
        self.drawdown.update(self.equity(mid_price))
    }

    /// Runs the §8.1 pre-trade checks for a candidate [`OrderCmd`]. Only
    /// [`OrderCmd::Place`] carries a position delta; `Cancel` and
    /// `CancelAllVenue` commands skip the position check but still respect
    /// the kill switch (check 4).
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
        let (order_size_base, venue) = match cmd {
            OrderCmd::Place(place) => (place.size * Decimal::from(place.side.sign()), place.venue),
            OrderCmd::Cancel(cancel) => (Decimal::ZERO, cancel.venue),
            OrderCmd::CancelAllVenue(v) => (Decimal::ZERO, *v),
        };

        let drawdown_pct = self.update_drawdown(mid_price);
        let daily_pnl_usd = self.drawdown.daily_pnl(self.equity(mid_price));

        let input = PreTradeCheckInput {
            net_base: self.position.net_base(),
            order_size_base,
            mid_price,
            daily_pnl_usd,
            current_drawdown_pct: drawdown_pct,
            kill_switch_active: self.kill_switch.is_triggered(),
            data_age_ms,
            venue,
            venue_status,
        };

        let result = self.limits.check(&input);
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
        let cmd = place_cmd(Side::Buy, dec!(0.1));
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

    fn place_cmd(side: Side, size: Decimal) -> OrderCmd {
        OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue: Venue::Binance,
            side,
            price: dec!(2000),
            size,
            post_only: true,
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
        };
        mgr.on_fill(&fill, dec!(2000));
        let snap = mgr.position_snapshot();
        assert_eq!(snap.net_eth, dec!(1));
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
        };
        mgr.on_fill(&buy, dec!(2000));
        // net_usd = -2000, net_base = 1. At mid=1000, equity = 10000 - 2000 + 1000 = 9000
        // daily_pnl = equity - day_start_equity(10000) = -1000, breaches -200 limit.
        let cmd = place_cmd(Side::Buy, dec!(0.01));
        let result = mgr.check_order(&cmd, dec!(1000), 100, VenueStatus::Connected);
        assert!(result.is_err());
        assert!(mgr.kill_switch.is_triggered());
    }
}
