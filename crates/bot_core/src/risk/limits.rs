//! Pre-trade checks (§8.1): run on every order, blocking, < 1us (no I/O,
//! pure memory reads — R-03, no `Mutex`).
//!
//! ```text
//! 1. Position check:    |net_eth + order_size| <= max_position_eth
//! 2. Daily loss check:  daily_loss_pct <= daily_loss_limit
//! 3. Drawdown check:    current_drawdown <= max_drawdown
//! 4. Kill switch:       kill_switch == false
//! 5. Stale data:        last_data_update < stale_threshold
//! 6. Venue health:      venue.status == healthy
//! ```

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{BotError, Venue, VenueStatus};

/// Configuration for [`RiskLimits::check`] (§3.4 `risk` + `market_data`
/// sections).
#[derive(Debug, Clone, Copy)]
pub struct RiskLimitsConfig {
    pub max_position_eth: Decimal,
    pub daily_loss_limit_usd: Decimal,
    pub max_drawdown_pct: f64,
    pub stale_threshold_ms: u64,
    /// Notional account capital (USD): the equity base for daily loss and
    /// drawdown. Without it equity starts at 0 and any dip after a tiny
    /// profit reads as a >100% drawdown.
    pub capital_usd: Decimal,
}

/// Inputs to a single pre-trade check, gathered from in-memory state
/// (`PositionState`, `PnLState`, health snapshots, kill switch) — no I/O.
#[derive(Debug, Clone, Copy)]
pub struct PreTradeCheckInput {
    /// Current net position (ETH), signed.
    pub net_eth: Decimal,
    /// Signed size of the order being checked (positive = buy, negative =
    /// sell), in ETH.
    pub order_size_eth: Decimal,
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
        // 1. Position check
        let resulting_position = (input.net_eth + input.order_size_eth).abs();
        if resulting_position > self.cfg.max_position_eth {
            return Err(BotError::RiskLimitBreached {
                limit: "max_position_eth".to_string(),
                value: shared_core::math::to_f64(resulting_position),
                max: shared_core::math::to_f64(self.cfg.max_position_eth),
            });
        }

        // 2. Daily loss check
        if -input.daily_pnl_usd > self.cfg.daily_loss_limit_usd {
            return Err(BotError::RiskLimitBreached {
                limit: "daily_loss_limit_usd".to_string(),
                value: shared_core::math::to_f64(-input.daily_pnl_usd),
                max: shared_core::math::to_f64(self.cfg.daily_loss_limit_usd),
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
            max_position_eth: dec!(2),
            daily_loss_limit_usd: dec!(200),
            max_drawdown_pct: 0.20,
            stale_threshold_ms: 500,
            capital_usd: dec!(10000),
        }
    }

    fn good_input() -> PreTradeCheckInput {
        PreTradeCheckInput {
            net_eth: dec!(0),
            order_size_eth: dec!(0.1),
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
        input.net_eth = dec!(1.95);
        input.order_size_eth = dec!(0.1); // 2.05 > 2.0
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "max_position_eth"));
    }

    #[test]
    fn position_check_passes_at_exact_limit() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.net_eth = dec!(1.9);
        input.order_size_eth = dec!(0.1); // exactly 2.0
        assert!(limits.check(&input).is_ok());
    }

    #[test]
    fn daily_loss_check_fails_when_breached() {
        let limits = RiskLimits::new(cfg());
        let mut input = good_input();
        input.daily_pnl_usd = dec!(-201);
        let err = limits.check(&input).unwrap_err();
        assert!(matches!(err, BotError::RiskLimitBreached { ref limit, .. } if limit == "daily_loss_limit_usd"));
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
