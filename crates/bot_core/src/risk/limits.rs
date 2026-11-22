//! Pre-trade checks (§8.1): run on every order, blocking, < 1us (no I/O,
//! pure memory reads — R-03, no `Mutex`).
//!
//! ```text
//! 1. Position check:    |net_base + order_size| <= max_position_usd / mid
//! 2. Daily loss check:  daily_loss_usd <= capital * daily_loss_pct
//! 3. Drawdown check:    current_drawdown <= max_drawdown
//! 4. Kill switch:       kill_switch == false
//! 5. Stale data:        last_data_update < stale_threshold
//! 6. Venue health:      venue.status == healthy
//! ```

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{BotError, Venue, VenueStatus};

use crate::config::usd_to_base;

/// Configuration for [`RiskLimits::check`] (§3.4 `risk` + `market_data`
/// sections).
#[derive(Debug, Clone, Copy)]
pub struct RiskLimitsConfig {
    /// Notional account capital (USD): the base every limit is a fraction of,
    /// and the equity base for daily loss and drawdown. Without it equity
    /// starts at 0 and any dip after a tiny profit reads as a >100% drawdown.
    pub capital_usd: Decimal,
    /// Max |net position| as a fraction of capital.
    pub max_position_pct: Decimal,
    /// Daily loss limit as a fraction of capital.
    pub daily_loss_pct: Decimal,
    pub max_drawdown_pct: f64,
    pub stale_threshold_ms: u64,
}

impl RiskLimitsConfig {
    /// Max |net position| in USD.
    #[must_use]
    pub fn max_position_usd(&self) -> Decimal {
        self.capital_usd * self.max_position_pct
    }

    /// Daily loss limit in USD.
    #[must_use]
    pub fn daily_loss_limit_usd(&self) -> Decimal {
        self.capital_usd * self.daily_loss_pct
    }

    /// Max |net position| in base units at `mid` (zero while `mid` is unknown).
    #[must_use]
    pub fn max_position_base(&self, mid: Decimal) -> Decimal {
        usd_to_base(self.max_position_usd(), mid)
    }
}

/// Inputs to a single pre-trade check, gathered from in-memory state
/// (`PositionState`, `PnLState`, health snapshots, kill switch) — no I/O.
#[derive(Debug, Clone, Copy)]
pub struct PreTradeCheckInput {
    /// Current net position (base units), signed.
    pub net_base: Decimal,
    /// Signed size of the order being checked (positive = buy, negative =
    /// sell), in base units.
    pub order_size_base: Decimal,
    /// Signed total remaining size of resting orders on the SAME side as the
    /// order being checked, across all venues (positive = open buys, negative
    /// = open sells). They are exposure that has not filled yet.
    pub open_same_side_base: Decimal,
    /// Mid price of the targeted venue, used to convert the USD position limit
    /// to base units (`<= 0` when the book is unknown).
    pub mid_price: Decimal,
    /// Today's realized + unrealized P&L (negative = loss).
    pub daily_pnl_usd: Decimal,
    /// Current drawdown from peak equity, as a fraction (e.g. `0.05` = 5%).
    pub current_drawdown_pct: f64,
    pub kill_switch_active: bool,
    /// Age of the most recent market-data update, in milliseconds.
    pub data_age_ms: u64,
    /// The venue this order/cancel targets (for the venue-health check and
    /// any resulting [`BotError::VenueError`]).
    pub venue: Venue,
    pub venue_status: VenueStatus,
}

/// Pure pre-trade risk checker (§8.1). Holds only configuration; all
/// dynamic state is passed in via [`PreTradeCheckInput`].
pub struct RiskLimits {
    cfg: RiskLimitsConfig,
}

impl RiskLimits {
    #[must_use]
    pub fn new(cfg: RiskLimitsConfig) -> Self {
        Self { cfg }
    }

    /// Runs all six pre-trade checks (§8.1) in order, returning the first
    /// failure as a typed [`BotError`], or `Ok(())` if all pass.
    pub fn check(&self, input: &PreTradeCheckInput) -> Result<(), BotError> {
        // 1. Position check, against the base-unit limit derived from the
        //    current mid. Only orders with a size carry a position delta; with
        //    no valid mid the limit cannot be derived, so such an order is
        //    refused rather than checked against a stale or zero limit.
        if !input.order_size_base.is_zero() {
            if input.mid_price <= Decimal::ZERO {
                return Err(BotError::StaleData {
                    age_ms: input.data_age_ms,
                });
            }
            // Worst case: every resting same-side order and this one fill.
            let resulting_position = (input.net_base + input.open_same_side_base + input.order_size_base).abs();
            let max_position = self.cfg.max_position_base(input.mid_price);
            // Over the limit (fills, or a mid jump shrank it) an order that
            // still leaves less exposure than now must pass, or the bot
            // could never work back.
            let reduces = resulting_position < input.net_base.abs();
            if resulting_position > max_position && !reduces {
                return Err(BotError::RiskLimitBreached {
                    limit: "max_position_pct".to_string(),
                    value: shared_core::math::to_f64(resulting_position),
                    max: shared_core::math::to_f64(max_position),
                });
            }
        }

        // 2. Daily loss check
        let daily_loss_limit = self.cfg.daily_loss_limit_usd();
        if -input.daily_pnl_usd > daily_loss_limit {
            return Err(BotError::RiskLimitBreached {
                limit: "daily_loss_pct".to_string(),
                value: shared_core::math::to_f64(-input.daily_pnl_usd),
                max: shared_core::math::to_f64(daily_loss_limit),
            });
        }

        // 3. Drawdown check
        if input.current_drawdown_pct > self.cfg.max_drawdown_pct {
            return Err(BotError::RiskLimitBreached {
                limit: "max_drawdown_pct".to_string(),
                value: input.current_drawdown_pct,
                max: self.cfg.max_drawdown_pct,
            });
        }

        // 4. Kill switch
        if input.kill_switch_active {
            return Err(BotError::KillSwitchActivated);
        }

        // 5. Stale data check
        if input.data_age_ms > self.cfg.stale_threshold_ms {
            return Err(BotError::StaleData {
                age_ms: input.data_age_ms,
            });
        }

        // 6. Venue health check
        if input.venue_status != VenueStatus::Connected {
            return Err(BotError::VenueError {
                venue: input.venue,
                message: format!("venue status is {:?}, expected Connected", input.venue_status),
            });
        }

        Ok(())
    }
}

/// Helper for computing `data_age_ms` from a last-update timestamp.
#[must_use]
pub fn data_age_ms(last_update: DateTime<Utc>, now: DateTime<Utc>) -> u64 {
    let delta = now - last_update;
    delta.num_milliseconds().max(0) as u64
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn cfg() -> RiskLimitsConfig {
        RiskLimitsConfig {
            // 40% of $10k = $4000 = 2 base units at mid 2000; 2% = $200.
            capital_usd: dec!(10000),
            max_position_pct: dec!(0.40),
            daily_loss_pct: dec!(0.02),
            max_drawdown_pct: 0.20,
            stale_threshold_ms: 500,
        }
    }

    fn good_input() -> PreTradeCheckInput {
        PreTradeCheckInput {
            net_base: dec!(0),
            order_size_base: dec!(0.1),
            open_same_side_base: dec!(0),
            mid_price: dec!(2000),
            daily_pnl_usd: dec!(10),
            current_drawdown_pct: 0.01,
            kill_switch_active: false,
            data_age_ms: 100,
            venue: Venue::Binance,
            venue_status: VenueStatus::Connected,
        }
    }

    #[test]
    fn all_checks_pass_for_healthy_input() {
        let limits = RiskLimits::new(cfg());
        assert!(limits.check(&good_input()).is_ok());
    }

    #[test]
    fn position_check_fails_when_exceeding_max() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.net_base = dec!(1.95);
        input.order_size_base = dec!(0.1); // 2.05 > 2.0
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "max_position_pct"));
    }

    #[test]
    fn position_check_passes_at_exact_limit() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.net_base = dec!(1.9);
        input.order_size_base = dec!(0.1); // exactly 2.0
        assert!(limits.check(&input).is_ok());
    }

    // ---- H-B13: resting orders count, reducing orders always pass ----

    #[test]
    fn resting_same_side_orders_count_toward_the_position_limit() {
        let limits = RiskLimits::new(cfg()); // max 2.0 at mid 2000
        let mut input = good_input();
        input.net_base = dec!(1.8);
        input.open_same_side_base = dec!(0.15); // resting bids
        input.order_size_base = dec!(0.1); // 1.8 + 0.15 + 0.1 = 2.05 > 2.0
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "max_position_pct"));
        input.order_size_base = dec!(0.05); // exactly 2.0
        assert!(limits.check(&input).is_ok());
    }

    #[test]
    fn resting_sells_count_toward_the_short_limit() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.net_base = dec!(-1.8);
        input.open_same_side_base = dec!(-0.15);
        input.order_size_base = dec!(-0.1); // -2.05
        assert!(limits.check(&input).is_err());
    }

    #[test]
    fn reducing_order_passes_when_over_the_limit() {
        let limits = RiskLimits::new(cfg()); // max 2.0
        let mut input = good_input();
        input.net_base = dec!(2.9);
        input.order_size_base = dec!(-0.25); // 2.65, still over, but smaller
        assert!(limits.check(&input).is_ok());
        input.order_size_base = dec!(0.25); // exposure-increasing: refused
        assert!(limits.check(&input).is_err());
    }

    #[test]
    fn reducing_short_order_passes_when_over_the_limit() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.net_base = dec!(-2.9);
        input.order_size_base = dec!(0.25);
        assert!(limits.check(&input).is_ok());
    }

    #[test]
    fn sell_that_flips_past_the_limit_is_refused_even_though_it_starts_reducing() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.net_base = dec!(0.1);
        input.open_same_side_base = dec!(-2.0); // resting sells already at the short limit
        input.order_size_base = dec!(-0.2); // worst case -2.1
        assert!(limits.check(&input).is_err());
    }

    fn capital_relative_cfg() -> RiskLimitsConfig {
        // H-U1 defaults: $10k capital, 50% max position, 3% daily loss.
        RiskLimitsConfig {
            capital_usd: dec!(10000),
            max_position_pct: dec!(0.50),
            daily_loss_pct: dec!(0.03),
            max_drawdown_pct: 0.20,
            stale_threshold_ms: 500,
        }
    }

    #[test]
    fn derives_usd_and_base_limits_from_capital_and_mid() {
        let cfg = capital_relative_cfg();
        assert_eq!(cfg.max_position_usd(), dec!(5000));
        assert_eq!(cfg.daily_loss_limit_usd(), dec!(300));
        assert_eq!(cfg.max_position_base(dec!(60000)).round_dp(4), dec!(0.0833)); // BTC
        assert_eq!(cfg.max_position_base(dec!(3000)).round_dp(4), dec!(1.6667)); // ETH
        assert_eq!(cfg.max_position_base(Decimal::ZERO), Decimal::ZERO);
    }

    #[test]
    fn position_limit_is_checked_against_the_base_limit_at_the_current_mid() {
        let limits = RiskLimits::new(capital_relative_cfg());
        // BTC at 60k: limit 0.0833 BTC. 0.08 + 0.005 = 0.085 > 0.0833 -> breach.
        let mut btc = good_input();
        btc.mid_price = dec!(60000);
        btc.net_base = dec!(0.08);
        btc.order_size_base = dec!(0.005);
        let err = limits.check(&btc).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "max_position_pct"));
        // The same base position is fine on ETH at 3k (limit 1.6667 ETH).
        let mut eth = good_input();
        eth.mid_price = dec!(3000);
        eth.net_base = dec!(0.08);
        eth.order_size_base = dec!(0.005);
        assert!(limits.check(&eth).is_ok());
    }

    #[test]
    fn position_limit_follows_the_mid_when_price_moves() {
        let limits = RiskLimits::new(capital_relative_cfg());
        let mut input = good_input();
        input.net_base = dec!(1.5);
        input.order_size_base = dec!(0.1); // 1.6 ETH
        input.mid_price = dec!(3000); // limit 1.6667 -> ok
        assert!(limits.check(&input).is_ok());
        input.mid_price = dec!(3300); // limit 1.5152 -> breach
        assert!(limits.check(&input).is_err());
    }

    #[test]
    fn order_without_a_mid_is_refused_but_cancels_pass() {
        let limits = RiskLimits::new(capital_relative_cfg());
        let mut place = good_input();
        place.mid_price = Decimal::ZERO;
        assert!(matches!(limits.check(&place).unwrap_err(), BotError::StaleData { .. }));
        let mut cancel = good_input();
        cancel.mid_price = Decimal::ZERO;
        cancel.order_size_base = Decimal::ZERO;
        assert!(limits.check(&cancel).is_ok());
    }

    #[test]
    fn daily_loss_limit_is_a_fraction_of_capital() {
        let limits = RiskLimits::new(capital_relative_cfg());
        let mut input = good_input();
        input.daily_pnl_usd = dec!(-299);
        assert!(limits.check(&input).is_ok());
        input.daily_pnl_usd = dec!(-301);
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, max, .. } if limit == "daily_loss_pct" && (max - 300.0).abs() < 1e-9));
    }

    #[test]
    fn daily_loss_check_fails_when_breached() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.daily_pnl_usd = dec!(-201);
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "daily_loss_pct"));
    }

    #[test]
    fn drawdown_check_fails_when_breached() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.current_drawdown_pct = 0.25;
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "max_drawdown_pct"));
    }

    #[test]
    fn kill_switch_check_fails_when_active() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.kill_switch_active = true;
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::KillSwitchActivated));
    }

    #[test]
    fn stale_data_check_fails_when_too_old() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.data_age_ms = 600;
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::StaleData { age_ms: 600 }));
    }

    #[test]
    fn venue_health_check_fails_when_degraded() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.venue_status = VenueStatus::Degraded;
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::VenueError { .. }));
    }

    #[test]
    fn checks_run_in_priority_order_kill_switch_before_stale_data() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.kill_switch_active = true;
        input.data_age_ms = 600; // also stale
        let err = limits.check(&input).unwrap_err();
        // kill switch (check 4) should be reported before stale data (check 5)
        assert!(matches!(err, BotError::KillSwitchActivated));
    }

    #[test]
    fn data_age_ms_computes_positive_delta() {
        let now = Utc::now();
        let earlier = now - chrono::Duration::milliseconds(250);
        assert_eq!(data_age_ms(earlier, now), 250);
    }

    #[test]
    fn data_age_ms_never_negative() {
        let now = Utc::now();
        let later = now + chrono::Duration::milliseconds(100);
        assert_eq!(data_age_ms(later, now), 0);
    }
}
