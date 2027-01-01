//! Pre-trade risk gate of every paper account (BLUEPRINT ADR-P5, F2-02, F3-07).
//!
//! Every order passes [`RiskGate::check`] and [`RiskGate::check_open_orders`]
//! before it reaches the paper engine. Defaults encode the owner's own rules
//! for the manual terminal (archive.md C8 / G): daily loss lock 5 % of
//! day-start equity (fees and funding included), leverage caps 20x BTC/ETH and
//! 5x alts. The optional limits are off there and set for strategies.
//!
//! While locked or killed only orders that reduce the position pass. Those
//! orders skip every limit on size; a reducing order that cannot rest (market
//! or IOC) also skips the limits on the number of orders, except
//! `max_orders_per_sec`: a position can always be closed.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::market::{InstrumentId, OrderKind, OrderRequest, Tif};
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
    /// A limit order may sit at most this far through the reference price, a
    /// stop-limit order through its trigger (bps); protects against fat-finger
    /// marketable limits.
    pub collar_bps: Decimal,
    /// Orders per second, counted over a sliding 1 s window.
    pub max_orders_per_sec: usize,
    /// Count the worst case of an order towards the position limits: every
    /// resting order of its side fills, and other orders close an opposite
    /// position first. Without it an order no larger than the position always
    /// passes, even if the resting ones already cover that position.
    pub worst_case_position: bool,
    /// Instruments that may be opened; `None` = all.
    pub instruments: Option<BTreeSet<InstrumentId>>,
    /// Notional of one order, at its own or the reference price, whichever is
    /// higher.
    pub max_order_usd: Option<Decimal>,
    /// A limit price may be at most this far from the reference, on both sides
    /// (bps).
    pub band_bps: Option<Decimal>,
    /// Open orders of the account. An order counts from submission until it is
    /// filled or its cancel has landed.
    pub max_open_orders: Option<usize>,
    /// Open orders on one venue.
    pub max_venue_orders: Option<usize>,
    /// A second, longer order-rate limit.
    pub order_window: Option<OrderWindow>,
    /// Fall from the equity peak, as a fraction of the peak, that kills the
    /// account until the kill is cleared.
    pub max_drawdown_pct: Option<Decimal>,
}

/// At most `max_orders` in any `secs` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderWindow {
    pub max_orders: usize,
    pub secs: u32,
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
            worst_case_position: false,
            instruments: None,
            max_order_usd: None,
            band_bps: None,
            max_open_orders: None,
            max_venue_orders: None,
            order_window: None,
            max_drawdown_pct: None,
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

/// Which limit refused an order. The text form is stable: strategies, stored
/// refusals and replay summaries match on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskCode {
    OrderRate,
    OrderWindow,
    Locked,
    Instrument,
    Collar,
    MaxOpenOrders,
    MaxVenueOrders,
    NoReference,
    MaxOrder,
    MaxPosition,
    Leverage,
    /// The stop of a manual position (TERM-01).
    Stop,
}

impl RiskCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OrderRate => "order_rate",
            Self::OrderWindow => "order_window",
            Self::Locked => "locked",
            Self::Instrument => "instrument",
            Self::Collar => "collar",
            Self::MaxOpenOrders => "max_open_orders",
            Self::MaxVenueOrders => "max_venue_orders",
            Self::NoReference => "no_reference",
            Self::MaxOrder => "max_order",
            Self::MaxPosition => "max_position",
            Self::Leverage => "leverage",
            Self::Stop => "stop",
        }
    }
}

/// An order the gate turned down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskRefusal {
    pub code: RiskCode,
    /// For people; may change.
    pub reason: String,
}

impl fmt::Display for RiskRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for RiskRefusal {}

fn refuse(code: RiskCode, reason: impl Into<String>) -> Result<(), RiskRefusal> {
    Err(RiskRefusal { code, reason: reason.into() })
}

/// Stop-limit orders, which count at their limit price instead of the reference
/// (TERM-03): the price they wait for may be far from the one of now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AtLimit {
    /// Venue units.
    pub qty: Decimal,
    /// Sum of quantity x limit price.
    pub value: Decimal,
}

impl AtLimit {
    /// Adds `qty` of an order, if it is a stop-limit order.
    pub fn add(&mut self, kind: OrderKind, qty: Decimal) {
        if let OrderKind::StopLimit { price, .. } = kind {
            self.qty += qty;
            self.value += qty * price;
        }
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
    /// The stop-limit orders among them.
    pub open_stop_limits: AtLimit,
    pub contract_size: Decimal,
    /// Daily loss / profit lock or kill is on.
    pub locked: bool,
}

/// Orders not finished yet, reduce-only ones included.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenOrders {
    /// On the venue of the order being checked.
    pub venue: usize,
    /// On all venues.
    pub total: usize,
}

/// Orders within a sliding time span.
#[derive(Debug, Clone)]
struct Rate {
    max: usize,
    span: Duration,
    sent: VecDeque<DateTime<Utc>>,
}

impl Rate {
    const fn new(max: usize, span: Duration) -> Self {
        Self { max, span, sent: VecDeque::new() }
    }

    fn full(&mut self, now: DateTime<Utc>) -> bool {
        while self.sent.front().is_some_and(|t| *t <= now - self.span) {
            self.sent.pop_front();
        }
        self.sent.len() >= self.max
    }
}

/// The gate. Stateless except for the order-rate windows.
#[derive(Debug, Clone)]
pub struct RiskGate {
    cfg: RiskCfg,
    second: Rate,
    window: Option<Rate>,
}

/// `true` when an order of `side` for `qty` only reduces `position`.
#[must_use]
pub fn only_reduces(side: Side, qty: Decimal, position: Decimal) -> bool {
    match side {
        Side::Buy => position < Decimal::ZERO && qty <= -position,
        Side::Sell => position > Decimal::ZERO && qty <= position,
    }
}

/// `true` when the order is gone right after it reached the venue. A stop-limit
/// order waits for its trigger whatever its time in force.
const fn never_rests(req: &OrderRequest) -> bool {
    matches!(req.kind, OrderKind::Market) || (matches!(req.tif, Tif::Ioc | Tif::Fok) && !matches!(req.kind, OrderKind::StopLimit { .. }))
}

impl RiskGate {
    #[must_use]
    pub fn new(cfg: RiskCfg) -> Self {
        let second = Rate::new(cfg.max_orders_per_sec, Duration::seconds(1));
        let window = cfg.order_window.map(|w| Rate::new(w.max_orders, Duration::seconds(w.secs.into())));
        Self { cfg, second, window }
    }

    #[must_use]
    pub const fn cfg(&self) -> &RiskCfg {
        &self.cfg
    }

    /// `true` when the order can only shrink the position; such orders pass
    /// while locked.
    #[must_use]
    pub fn reduces(&self, req: &OrderRequest, v: &RiskView) -> bool {
        let resting = if self.cfg.worst_case_position { v.open_same_side } else { Decimal::ZERO };
        req.reduce_only || only_reduces(req.side, req.qty + resting, v.position)
    }

    /// Checks everything but the number of open orders. Every call counts
    /// towards the order rate, unless the rate itself refuses it.
    ///
    /// # Errors
    /// The limit that refuses the order.
    pub fn check(&mut self, req: &OrderRequest, v: &RiskView, now: DateTime<Utc>) -> Result<(), RiskRefusal> {
        if self.second.full(now) {
            return refuse(RiskCode::OrderRate, format!("order rate above {}/s", self.cfg.max_orders_per_sec));
        }
        let reducing = self.reduces(req, v);
        if let (Some(window), Some(w)) = (&mut self.window, self.cfg.order_window) {
            if window.full(now) && !(reducing && never_rests(req)) {
                return refuse(RiskCode::OrderWindow, format!("order rate above {} in {} s", w.max_orders, w.secs));
            }
            window.sent.push_back(now);
        }
        self.second.sent.push_back(now);

        if v.locked && !reducing {
            return refuse(RiskCode::Locked, "trading locked: only orders that reduce the position are allowed");
        }
        if !reducing && self.cfg.instruments.as_ref().is_some_and(|all| !all.contains(&req.instrument)) {
            return refuse(RiskCode::Instrument, format!("{} may not be opened by this account", req.instrument));
        }
        let priced = match req.kind {
            OrderKind::Limit { price } => v.reference.map(|r| (price, r)),
            // The price will be at the trigger when the limit starts to count.
            OrderKind::StopLimit { trigger, price } => Some((price, trigger)),
            OrderKind::Market | OrderKind::StopMarket { .. } => None,
        };
        if let Some((price, r)) = priced {
            let band = r * self.cfg.collar_bps / Decimal::from(10_000);
            let through = match req.side {
                Side::Buy => price > r + band,
                Side::Sell => price < r - band,
            };
            if through {
                return refuse(RiskCode::Collar, format!("limit price {price} is more than {} bps through {r}", self.cfg.collar_bps));
            }
            if let Some(bps) = self.cfg.band_bps.filter(|bps| (price - r).abs() * Decimal::from(10_000) > r * bps) {
                return refuse(RiskCode::Collar, format!("limit price {price} is more than {bps} bps from {r}"));
            }
        }
        if reducing {
            return Ok(());
        }
        let Some(r) = v.reference else {
            return refuse(RiskCode::NoReference, "no reference price yet");
        };
        if let Some(max) = self.cfg.max_order_usd {
            let price = match req.kind {
                OrderKind::Limit { price } | OrderKind::StopLimit { price, .. } | OrderKind::StopMarket { trigger: price } => price.max(r),
                OrderKind::Market => r,
            };
            let notional = req.qty * v.contract_size * price;
            if notional > max {
                return refuse(RiskCode::MaxOrder, format!("order notional {notional:.0} > max {max}"));
            }
        }
        // Position in the direction of the order.
        let toward = match req.side {
            Side::Buy => v.position,
            Side::Sell => -v.position,
        };
        let adding = v.open_same_side + req.qty;
        let exposure = if self.cfg.worst_case_position { toward.max(Decimal::ZERO) + adding } else { (toward + adding).abs() };
        let mut at_limit = v.open_stop_limits;
        at_limit.add(req.kind, req.qty);
        let notional = if at_limit.qty.is_zero() {
            exposure * v.contract_size * r
        } else {
            // What closes an opposite position first is no exposure.
            let stop_limits = at_limit.qty.min(exposure);
            ((exposure - stop_limits) * r + at_limit.value * stop_limits / at_limit.qty) * v.contract_size
        };
        if notional > self.cfg.max_position_usd {
            return refuse(RiskCode::MaxPosition, format!("position would be {notional:.0} > max {}", self.cfg.max_position_usd));
        }
        let cap = v.equity.max(Decimal::ZERO) * self.cfg.leverage_cap(&req.instrument.symbol);
        if notional > cap {
            return refuse(
                RiskCode::Leverage,
                format!("position would be {notional:.0} > {}x equity ({cap:.0})", self.cfg.leverage_cap(&req.instrument.symbol)),
            );
        }
        Ok(())
    }

    /// Checks the number of open orders, this one not yet counted.
    ///
    /// # Errors
    /// The limit that is already reached.
    pub fn check_open_orders(&self, req: &OrderRequest, v: &RiskView, open: OpenOrders) -> Result<(), RiskRefusal> {
        if self.reduces(req, v) && never_rests(req) {
            return Ok(());
        }
        if let Some(max) = self.cfg.max_open_orders.filter(|max| open.total >= *max) {
            return refuse(RiskCode::MaxOpenOrders, format!("{} orders open, max {max}", open.total));
        }
        if let Some(max) = self.cfg.max_venue_orders.filter(|max| open.venue >= *max) {
            return refuse(RiskCode::MaxVenueOrders, format!("{} orders open on {}, max {max}", open.venue, req.instrument.venue));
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
        RiskView { equity: dec!(10000), reference: Some(dec!(100)), position, open_same_side: dec!(0), open_stop_limits: AtLimit::default(), contract_size: dec!(1), locked }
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
