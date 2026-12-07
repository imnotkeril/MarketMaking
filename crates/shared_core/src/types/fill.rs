//! Fill, quote, regime, position, P&L, and signal state types (ТЗ §6.1).

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::venue::{Regime, Side, Venue};

/// A fill (full or partial) of one of our resting orders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub fill_id: String,
    pub venue: Venue,
    pub side: Side,
    pub size: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub pnl: Option<Decimal>,
    pub order_id: String,
    pub timestamp: DateTime<Utc>,
    /// Aggregated (cross-venue) mid when the order was decided (F-05); the
    /// reference of the edge in the P&L attribution. `None` for rows from
    /// before F-05 or when the order id was not known to the forwarder.
    #[serde(default)]
    pub mid_at_quote: Option<Decimal>,
    /// Aggregated mid at fill time (F-05); replayed on restart instead of
    /// the fill price. `None` for older rows.
    #[serde(default)]
    pub mid_at_fill: Option<Decimal>,
}

/// A quote (bid+ask) produced by the Quoting Engine for one venue (§5.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    pub venue: Venue,
    pub bid: Decimal,
    pub ask: Decimal,
    pub bid_size: Decimal,
    pub ask_size: Decimal,
    /// Inventory skew applied, in basis points (signed; §8.2).
    pub skew_bps: f64,
    pub timestamp: DateTime<Utc>,
}

/// Output of the regime classifier (§5.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegimeState {
    pub regime: Regime,
    /// Confidence in `[0.0, 1.0]`.
    pub confidence: f64,
    pub spread_mult: f64,
    pub size_mult: f64,
    pub timestamp: DateTime<Utc>,
}

/// Aggregate net position across all venues (§8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionState {
    pub net_eth: Decimal,
    pub net_usd: Decimal,
    pub avg_entry: Decimal,
    pub max_allowed_eth: Decimal,
    /// `|net_eth| / max_allowed_eth`, as a percentage in `[0, 100+]`.
    pub utilization_pct: f64,
    /// Current drawdown from peak equity as a fraction (`0.05` = 5%).
    /// Filled in by the risk manager (the position tracker alone reports 0).
    pub drawdown_pct: f64,
    pub timestamp: DateTime<Utc>,
}

impl Default for PositionState {
    fn default() -> Self {
        Self {
            net_eth: Decimal::ZERO,
            net_usd: Decimal::ZERO,
            avg_entry: Decimal::ZERO,
            max_allowed_eth: Decimal::ZERO,
            utilization_pct: 0.0,
            drawdown_pct: 0.0,
            timestamp: DateTime::<Utc>::UNIX_EPOCH,
        }
    }
}

/// P&L decomposition (§5.6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PnLState {
    pub realized: Decimal,
    pub unrealized_mid: Decimal,
    pub fees_paid: Decimal,
    pub net: Decimal,
    pub spread_capture: Decimal,
    pub inventory_risk: Decimal,
    pub adverse_selection: Decimal,
    /// P&L of the risk manager's daily window (equity incl. fees vs the
    /// day-start equity): the number the daily-loss limit checks. `net`
    /// above is the RUN P&L and must not be compared with the daily limit.
    /// `None` from the bare P&L account (no equity context).
    #[serde(default)]
    pub daily_pnl: Option<Decimal>,
    pub timestamp: DateTime<Utc>,
}

/// Microstructure signal vector, published once per tick (§5.2).
///
/// `ofi`, `momentum` are dimensionless ratios in `[-1, 1]`; `vol_accel` and
/// `spread_bps` are scale-dependent. All `f64` per R-05 (signal ratios, not
/// money).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalState {
    pub cum_delta: f64,
    /// Order flow imbalance, in `[-1.0, 1.0]`.
    pub ofi: f64,
    /// Trade momentum, in `[-1.0, 1.0]`.
    pub momentum: f64,
    pub vol_accel: f64,
    pub spread_bps: f64,
    pub timestamp: DateTime<Utc>,
}

/// Severity of an `Alert` (Page 1.15 / `alerts` table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum AlertSeverity {
    Info,
    Warning,
    Error,
    Critical,
}

/// Category of an `Alert` (`alerts.kind`, ARCHITECTURE §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AlertKind {
    VenueError,
    StaleData,
    Reconciliation,
    RiskWarning,
    System,
}

/// An operational alert (log-only in MVP per SPEC §1/§6; persisted to
/// `alerts` and broadcast on `alert_tx`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub severity: AlertSeverity,
    pub kind: AlertKind,
    pub venue: Option<Venue>,
    pub message: String,
    pub timestamp: DateTime<Utc>,
}

/// A venue health sample (Page 6.1/6.2, ARCHITECTURE §4 `venue_health`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthSnapshot {
    pub venue: Venue,
    pub status: super::venue::VenueStatus,
    pub latency_ms: Option<f64>,
    /// Messages per second over the sampling window.
    pub update_rate: Option<f64>,
    pub timestamp: DateTime<Utc>,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rmp_serde::{from_slice, to_vec};

    use super::*;

    #[test]
    fn fill_serde_msgpack_roundtrip() {
        let fill = Fill {
            fill_id: "f-1".into(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: Decimal::new(15, 1),  // 1.5
            price: Decimal::new(297_840, 2), // 2978.40
            fee: Decimal::ZERO,
            pnl: Some(Decimal::new(123, 2)),
            order_id: "o-1".into(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        };

        let bytes = to_vec(&fill).expect("encode");
        let decoded: Fill = from_slice(&bytes).expect("decode");
        assert_eq!(fill, decoded);
    }

    #[test]
    fn position_state_default_is_zeroed() {
        let pos = PositionState::default();
        assert_eq!(pos.net_eth, Decimal::ZERO);
        assert_eq!(pos.utilization_pct, 0.0);
    }
}
