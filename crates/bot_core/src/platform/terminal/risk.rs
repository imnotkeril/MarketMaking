//! Pre-trade risk gate of the manual terminal (BLUEPRINT ADR-P5, F2-02).
//!
//! Every intent passes [`RiskGate::check`] before it reaches the paper
//! engine. Defaults encode the owner's own rules (archive.md C8 / G): daily
//! loss lock 5 % of day-start equity (fees and funding included), leverage
//! caps 20x BTC/ETH and 5x alts. While locked or killed only orders that
//! reduce the position pass.

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::market::{OrderKind, OrderRequest};
use shared_core::types::Side;

/// Risk limits (config `terminal.yaml`, section `risk`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RiskCfg {
    /// Daily loss lock as a fraction of day-start equity (0.05 = 5 %).
    pub daily_loss_pct: Decimal,
    /// Optional profit lock as a fraction of day-start equity.
    pub profit_lock_pct: Option<Decimal>,
    /// Leverage cap for symbols in `majors`.
    pub leverage_major: Decimal,
    /// Leverage cap for every other symbol.
    pub leverage_alt: Decimal,
    /// Venue symbols treated as majors.
    pub majors: Vec<String>,
    /// Absolute cap on one instrument's position notional (quote units).
    pub max_position_usd: Decimal,
    /// A limit order may sit at most this far through the reference price
    /// (bps); protects against fat-finger marketable limits.
    pub collar_bps: Decimal,
    /// Orders per second, counted over a sliding 1 s window.
    pub max_orders_per_sec: usize,
}

impl Default for RiskCfg {
    fn default() -> Self {
        Self {
            daily_loss_pct: Decimal::new(5, 2),
            profit_lock_pct: None,
            leverage_major: Decimal::from(20),
            leverage_alt: Decimal::from(5),
            majors: vec!["BTCUSDT".into(), "ETHUSDT".into()],
            max_position_usd: Decimal::from(200_000),
            collar_bps: Decimal::from(100),
            max_orders_per_sec: 10,
        }
    }
}

impl RiskCfg {
    /// Leverage cap of a symbol.
    #[must_use]
    pub fn leverage_cap(&self, symbol: &str) -> Decimal {
        if self.majors.iter().any(|m| m == symbol) { self.leverage_major } else { self.leverage_alt }
    }
}

/// What the gate needs to know about the account and the instrument.
#[derive(Debug, Clone, Copy)]
pub struct RiskView {
    pub equity: Decimal,
    /// Mark, else mid, else last trade.
    pub reference: Option<Decimal>,
    /// Signed position in venue units.
    pub position: Decimal,
    /// Open (unfilled, non-reduce-only) quantity of orders on the same side.
    pub open_same_side: Decimal,
    pub contract_size: Decimal,
    /// Daily loss / profit lock or kill is on.
    pub locked: bool,
}

/// The gate. Stateless except for the order-rate window.
#[derive(Debug, Clone)]
pub struct RiskGate {
    cfg: RiskCfg,
    recent: VecDeque<DateTime<Utc>>,
}

/// `true` when an order of `side` for `qty` only reduces `position`.
#[must_use]
pub fn only_reduces(side: Side, qty: Decimal, position: Decimal) -> bool {
    match side {
        Side::Buy => position < Decimal::ZERO && qty <= -position,
        Side::Sell => position > Decimal::ZERO && qty <= position,
    }
}

impl RiskGate {
    #[must_use]
    pub const fn new(cfg: RiskCfg) -> Self {
        Self { cfg, recent: VecDeque::new() }
    }

    #[must_use]
    pub const fn cfg(&self) -> &RiskCfg {
        &self.cfg
    }

    /// Checks one order.
    ///
    /// # Errors
    /// The human-readable reason the order is refused.
    pub fn check(&mut self, req: &OrderRequest, v: &RiskView, now: DateTime<Utc>) -> Result<(), String> {
        while self.recent.front().is_some_and(|t| *t <= now - Duration::seconds(1)) {
            self.recent.pop_front();
        }
        if self.recent.len() >= self.cfg.max_orders_per_sec {
            return Err(format!("order rate above {}/s", self.cfg.max_orders_per_sec));
        }
        self.recent.push_back(now);

        let reducing = req.reduce_only || only_reduces(req.side, req.qty, v.position);
        if v.locked && !reducing {
            return Err("trading locked: only orders that reduce the position are allowed".into());
        }
        if let (OrderKind::Limit { price }, Some(r)) = (req.kind, v.reference) {
            let band = r * self.cfg.collar_bps / Decimal::from(10_000);
            let through = match req.side {
                Side::Buy => price > r + band,
                Side::Sell => price < r - band,
            };
            if through {
                return Err(format!("limit price {price} is more than {} bps through {r}", self.cfg.collar_bps));
            }
        }
        if reducing {
            return Ok(());
        }
        let Some(r) = v.reference else {
            return Err("no reference price yet".into());
        };
        let signed = match req.side {
            Side::Buy => v.position + v.open_same_side + req.qty,
            Side::Sell => v.position - v.open_same_side - req.qty,
        };
        let notional = signed.abs() * v.contract_size * r;
        if notional > self.cfg.max_position_usd {
            return Err(format!("position would be {notional:.0} > max {}", self.cfg.max_position_usd));
        }
        let cap = v.equity.max(Decimal::ZERO) * self.cfg.leverage_cap(&req.instrument.symbol);
        if notional > cap {
            return Err(format!(
                "position would be {notional:.0} > {}x equity ({cap:.0})",
                self.cfg.leverage_cap(&req.instrument.symbol)
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::{InstrumentId, Kind, Tif, VenueId};

    fn req(symbol: &str, side: Side, qty: Decimal, kind: OrderKind) -> OrderRequest {
        OrderRequest {
            client_id: "c".into(),
            instrument: InstrumentId::new(VenueId::new("binance_usdm").unwrap(), symbol, Kind::Perp).unwrap(),
            side,
            qty,
            kind,
            tif: Tif::Gtc,
            reduce_only: false,
        }
    }

    fn view(position: Decimal, locked: bool) -> RiskView {
        RiskView { equity: dec!(10000), reference: Some(dec!(100)), position, open_same_side: dec!(0), contract_size: dec!(1), locked }
    }

    fn t(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
    }

    #[test]
    fn should_cap_leverage_by_symbol_class() {
        let mut g = RiskGate::new(RiskCfg::default());
        // 5x of 10k = 50k = 500 units at 100 for an alt
        assert!(g.check(&req("SOLUSDT", Side::Buy, dec!(500), OrderKind::Market), &view(dec!(0), false), t(0)).is_ok());
        assert!(g.check(&req("SOLUSDT", Side::Buy, dec!(501), OrderKind::Market), &view(dec!(0), false), t(1)).is_err());
        assert!(g.check(&req("BTCUSDT", Side::Buy, dec!(2000), OrderKind::Market), &view(dec!(0), false), t(2)).is_ok());
        let mut v = view(dec!(400), false);
        v.open_same_side = dec!(100);
        assert!(g.check(&req("SOLUSDT", Side::Buy, dec!(1), OrderKind::Market), &v, t(3)).is_err());
    }

    #[test]
    fn should_allow_only_reducing_orders_when_locked() {
        let mut g = RiskGate::new(RiskCfg::default());
        let v = view(dec!(3), true);
        assert!(g.check(&req("BTCUSDT", Side::Buy, dec!(1), OrderKind::Market), &v, t(0)).is_err());
        assert!(g.check(&req("BTCUSDT", Side::Sell, dec!(3), OrderKind::Market), &v, t(1)).is_ok());
        assert!(g.check(&req("BTCUSDT", Side::Sell, dec!(4), OrderKind::Market), &v, t(2)).is_err(), "a flip is not a reduction");
    }

    #[test]
    fn should_collar_marketable_limits_but_not_passive_ones() {
        let mut g = RiskGate::new(RiskCfg::default());
        let v = view(dec!(0), false);
        assert!(g.check(&req("BTCUSDT", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(101) }), &v, t(0)).is_ok());
        assert!(g.check(&req("BTCUSDT", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(101.1) }), &v, t(1)).is_err());
        assert!(g.check(&req("BTCUSDT", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(50) }), &v, t(2)).is_ok());
    }

    #[test]
    fn should_limit_order_rate_over_a_sliding_second() {
        let mut g = RiskGate::new(RiskCfg { max_orders_per_sec: 2, ..RiskCfg::default() });
        let v = view(dec!(0), false);
        let r = req("BTCUSDT", Side::Buy, dec!(1), OrderKind::Market);
        assert!(g.check(&r, &v, t(0)).is_ok());
        assert!(g.check(&r, &v, t(500)).is_ok());
        assert!(g.check(&r, &v, t(900)).is_err());
        assert!(g.check(&r, &v, t(1001)).is_ok());
    }
}
