//! Application configuration loader (ТЗ §3.4, ARCHITECTURE §6).
//!
//! Layers `config/config.yaml` (or `$CONFIG_PATH`) with environment
//! variables (`.env`), validates the result, and exposes a typed
//! [`AppConfig`]. Per R-04, all money/size values are [`Decimal`].

use std::path::Path;

use config::{Config, Environment, File};
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::types::{BotError, Venue};
use shared_core::venues::{FeeConfig, FillModel, LatencyConfig};

use crate::signals::vol_acceleration::VolSampling;

/// Default path to the YAML config file, relative to the process working
/// directory (overridable via `CONFIG_PATH`).
const DEFAULT_CONFIG_PATH: &str = "config/config.yaml";

#[derive(Debug, Clone, Deserialize)]
pub struct TradingConfig {
    pub symbol: String,
    pub symbols: SymbolMap,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SymbolMap {
    pub binance: String,
    pub coinbase: String,
    pub kraken: String,
}

impl SymbolMap {
    /// Returns the venue-native symbol spelling for `venue`.
    #[must_use]
    pub fn for_venue(&self, venue: Venue) -> &str {
        match venue {
            Venue::Binance => &self.binance,
            Venue::Coinbase => &self.coinbase,
            Venue::Kraken => &self.kraken,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReconnectConfig {
    pub initial_backoff_secs: u64,
    pub max_backoff_secs: u64,
    pub degraded_after_attempts: u32,
    pub down_after_attempts: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MarketDataConfig {
    pub stale_threshold_ms: u64,
    pub orderbook_depth: usize,
    pub tape_window_secs: u64,
    /// A venue whose mid is farther than this from every other fresh venue
    /// is not quoted (stuck or desynced book). 0 disables the check.
    #[serde(default = "default_max_venue_divergence_bps")]
    pub max_venue_divergence_bps: Decimal,
    pub reconnect: ReconnectConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SignalsConfig {
    pub cum_delta_window_secs: u64,
    pub ofi_levels: usize,
    pub momentum_window_trades: usize,
    pub vol_window_size: usize,
    pub vol_sample_interval_secs: f64,
    /// What a volatility sample is: every book update (default) or one mid per
    /// `vol_sample_interval_secs` and venue.
    #[serde(default)]
    pub vol_sampling: VolSampling,
    pub large_print_threshold_eth: Decimal,
    pub large_print_tail_window_secs: u64,
    pub large_print_tail_threshold: usize,
}

impl SignalsConfig {
    /// Checks what only `vol_sampling: time` needs, so that every config that
    /// loaded before still does.
    fn validate(&self) -> Result<(), BotError> {
        if self.vol_sampling == VolSampling::Time {
            if !(0.001..=3600.0).contains(&self.vol_sample_interval_secs) {
                return Err(BotError::ConfigError(
                    "signals.vol_sample_interval_secs must be in 0.001..=3600 with vol_sampling: time".to_string(),
                ));
            }
            if self.vol_window_size < 2 {
                return Err(BotError::ConfigError(
                    "signals.vol_window_size must be >= 2 with vol_sampling: time".to_string(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegimeMultiplier {
    pub spread_mult: f64,
    pub size_mult: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegimeMultipliers {
    pub ranging: RegimeMultiplier,
    pub trending: RegimeMultiplier,
    pub chaotic: RegimeMultiplier,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegimeConfig {
    pub chaotic_vol_threshold: f64,
    pub trending_momentum_threshold: f64,
    pub min_confidence: f64,
    pub max_confidence: f64,
    pub multipliers: RegimeMultipliers,
    /// Optional path to a trained GMM model file (joblib, produced by
    /// `python/train_regime.py`). When set AND the `ml` feature is compiled
    /// in AND the file exists, the `PyO3` [`crate::regime::classifier::GmmClassifier`]
    /// is used; otherwise the rule-based fallback (§5.3). Defaults to `None`.
    #[serde(default)]
    pub model_path: Option<String>,
    /// Consecutive classifier ticks (1 s each) a new regime must hold before
    /// it is published; CHAOTIC escalation is immediate. 0/1 = off.
    #[serde(default = "default_regime_confirm_ticks")]
    pub confirm_ticks: u32,
}

fn default_regime_confirm_ticks() -> u32 {
    5
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuotingConfig {
    pub cycle_interval_ms: u64,
    pub base_spread_bps: Decimal,
    pub max_skew_bps: Decimal,
    /// Quote size as a fraction of `risk.capital_usd` (H-B11). The bot converts
    /// it to base units from the live mid each cycle, so it is pair-agnostic.
    pub quote_notional_pct: Decimal,
    pub risk_aversion_gamma: f64,
    /// A resting side is moved toward the market once the desired price is
    /// this many bps more aggressive than the resting one (see
    /// `quoting::engine::plan_requote`).
    #[serde(default = "default_requote_threshold_bps")]
    pub requote_threshold_bps: Decimal,
    /// Resting quotes older than this are replaced at the desired prices
    /// even if nothing moved (refreshes skew/size, recovers rejected places).
    #[serde(default = "default_max_quote_life_ms")]
    pub max_quote_life_ms: u64,
    /// Distance kept from the venue's opposite touch, in price ticks: a
    /// post-only side closer than this joins its own touch instead (R-25).
    #[serde(default = "default_touch_margin_ticks")]
    pub touch_margin_ticks: u32,
    /// Reference price the quotes are centred on: the venue mid, or the mid
    /// moved by the lead-venue (Binance) microprice offset (S2-T03).
    #[serde(default)]
    pub fair_value: FairValueMode,
    /// Order-flow-imbalance shift of the fair value, in bps per unit of
    /// normalised OFI (0 = off). Valid range 0..=1.
    #[serde(default)]
    pub ofi_alpha_bps: Decimal,
    /// `ofi_norm` is clipped to +-this before it is multiplied by the alpha.
    #[serde(default = "default_ofi_clip")]
    pub ofi_clip: Decimal,
    /// Hard cap on the OFI shift in bps (|shift| <= this).
    #[serde(default = "default_ofi_max_shift_bps")]
    pub ofi_max_shift_bps: Decimal,
    /// Toxicity-adaptive spread (S2-T02); default off.
    #[serde(default)]
    pub toxicity: ToxicityConfig,
    /// Inventory age limit (T-09): seconds a position of at least
    /// `inventory_age_min_frac` x max position may stay on one side before
    /// its reducing side joins the touch. 0 = off (0..=86400).
    #[serde(default)]
    pub inventory_age_secs: u64,
    /// Share of the max position (0, 1] above which the age clock runs.
    #[serde(default = "default_inventory_age_min_frac")]
    pub inventory_age_min_frac: Decimal,
    /// Per-venue economics (T-06): extra distance in bps added to each side
    /// on that venue (maker fee + measured adverse). Not scaled by the
    /// regime multiplier. 0..=20 each; default 0.
    #[serde(default)]
    pub venue_spread_offset_bps: VenueSpreadOffsets,
    /// Event-driven requote (S3-E01): a venue's book update re-runs the
    /// requote decision for that venue at once, instead of waiting for the
    /// next cycle. The cycle stays as the fallback (refresh, max life, stale).
    #[serde(default)]
    pub event_driven: bool,
    /// Min time between two requotes of one venue on the event path, ms
    /// (10..=10000). The order-rate cap (`risk.max_orders_per_window`) is
    /// enforced on top of it.
    #[serde(default = "default_min_requote_ms")]
    pub min_requote_ms: u64,
    /// Lead-venue fair value (S3-E03): Coinbase and Kraken are quoted around
    /// `binance_mid + basis(venue)` instead of their own (lagging) mid. The
    /// basis is an EWMA of `venue_mid - binance_mid`; a stale Binance book falls
    /// back to the venue's own mid. Spread, skew and size are unchanged.
    #[serde(default)]
    pub lead_fair_value: bool,
    /// Half-life of the basis EWMA, seconds (0.5..=3600).
    #[serde(default = "default_basis_halflife_s")]
    pub basis_halflife_s: f64,
    /// Lead-move side pull (S3-E02); default off.
    #[serde(default)]
    pub lead_pull: LeadPullConfig,
    /// Spread / skew model (S3-T01): `linear_skew` (default) or `as`
    /// (Avellaneda-Stoikov, uses `risk_aversion_gamma` and `avellaneda`).
    #[serde(default)]
    pub model: QuotingModel,
    /// Parameters of `model: as`.
    #[serde(default)]
    pub avellaneda: AvellanedaConfig,
}

/// `quoting.model` (S3-T01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotingModel {
    /// Regime-scaled base spread + linear inventory skew (§5.4).
    #[default]
    LinearSkew,
    /// Avellaneda-Stoikov reservation price and spread (`quoting::avellaneda`).
    As,
}

impl QuotingModel {
    /// Parses `linear_skew` | `as` (the `MM_QUOTING_MODEL` spelling).
    ///
    /// # Errors
    /// Returns a message for any other value.
    pub fn parse(v: &str) -> Result<Self, String> {
        match v.trim().to_ascii_lowercase().as_str() {
            "linear_skew" | "linear" => Ok(Self::LinearSkew),
            "as" | "avellaneda" => Ok(Self::As),
            other => Err(format!("expected linear_skew|as, got {other:?}")),
        }
    }
}

/// `quoting.avellaneda` (S3-T01). `k` is fitted by `research/s3_as/fit_k.py`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AvellanedaConfig {
    /// Horizon in seconds (1..=3600).
    pub tau_s: f64,
    /// Half-life of the mid variance EWMA, seconds (1..=3600).
    pub vol_halflife_s: f64,
    /// Fill-intensity decay per venue, 1/bps (0, 20].
    pub k_per_bps: AsVenueK,
    /// Full-spread clamp in bps, 0 <= min <= max <= 200.
    pub min_spread_bps: f64,
    pub max_spread_bps: f64,
}

impl Default for AvellanedaConfig {
    fn default() -> Self {
        Self { tau_s: 60.0, vol_halflife_s: 60.0, k_per_bps: AsVenueK::default(), min_spread_bps: 2.0, max_spread_bps: 40.0 }
    }
}

/// `quoting.avellaneda.k_per_bps`; defaults = pooled fit on the 6 training windows, ETH/BTC
/// averaged (`research/s3_as`, the 2026-12-07 hold-out excluded).
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default)]
pub struct AsVenueK {
    pub binance: f64,
    pub coinbase: f64,
    pub kraken: f64,
}

impl Default for AsVenueK {
    fn default() -> Self {
        Self { binance: 0.48, coinbase: 0.25, kraken: 0.35 }
    }
}

impl QuotingConfig {
    /// Engine settings of `model: as`; `None` for the linear model.
    #[must_use]
    pub fn as_settings(&self) -> Option<crate::quoting::AsSettings> {
        (self.model == QuotingModel::As).then(|| {
            let a = &self.avellaneda;
            crate::quoting::AsSettings {
                gamma: self.risk_aversion_gamma,
                tau_s: a.tau_s,
                vol_halflife_s: a.vol_halflife_s,
                k: crate::quoting::VenueK { binance: a.k_per_bps.binance, coinbase: a.k_per_bps.coinbase, kraken: a.k_per_bps.kraken },
                min_spread_bps: a.min_spread_bps,
                max_spread_bps: a.max_spread_bps,
            }
        })
    }
}

/// `quoting.lead_pull` (S3-E02): a Binance move of `pull_move_bps` within
/// `pull_window_ms` cancels, on Coinbase and Kraken, the side the move runs
/// into (asks on an up-move, bids on a down-move) until that venue is within
/// `pull_catchup_bps` of Binance or `pull_max_ms` passed.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LeadPullConfig {
    pub enabled: bool,
    /// Binance move that triggers a pull, bps (0.1..=50).
    pub pull_move_bps: Decimal,
    /// Window of the move, ms (50..=5000).
    pub pull_window_ms: u64,
    /// A pull ends once the venue is within this many bps of Binance (0..=20).
    pub pull_catchup_bps: Decimal,
    /// Longest a side stays pulled, ms (100..=30000).
    pub pull_max_ms: u64,
}

impl Default for LeadPullConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            pull_move_bps: Decimal::TWO,
            pull_window_ms: 500,
            pull_catchup_bps: Decimal::new(5, 1),
            pull_max_ms: 2_000,
        }
    }
}

/// `quoting.venue_spread_offset_bps` (T-06).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct VenueSpreadOffsets {
    pub binance: Decimal,
    pub coinbase: Decimal,
    pub kraken: Decimal,
}

impl VenueSpreadOffsets {
    /// Offset of one venue in bps.
    #[must_use]
    pub fn get(&self, venue: shared_core::types::Venue) -> Decimal {
        use shared_core::types::Venue;
        match venue {
            Venue::Binance => self.binance,
            Venue::Coinbase => self.coinbase,
            Venue::Kraken => self.kraken,
        }
    }
}

/// `quoting.toxicity` (S2-T02): widens both sides from the markout EWMA, VPIN
/// and the large-print tail, and the side flow runs into on a directional
/// signal. Formula in `quoting::toxicity`. Every key is bounded in `validate`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ToxicityConfig {
    /// Master switch; `false` leaves the quotes exactly as without the feature.
    pub enabled: bool,
    /// Upper bound of the both-sides factor (1.0..=5.0); the factor is in `[1, max_factor]`.
    pub max_factor: f64,
    /// EWMA weight of a new 5 s markout sample (0 < a <= 1).
    pub markout_ewma_alpha: f64,
    /// Half-life of the EWMA while no new fill arrives, seconds.
    pub markout_decay_secs: f64,
    /// Adverse 5 s markout (bps) at which the markout component saturates.
    pub markout_ref_bps: f64,
    /// Notional of one VPIN volume bucket, USD.
    pub vpin_bucket_usd: f64,
    /// Number of buckets averaged into VPIN.
    pub vpin_buckets: usize,
    /// VPIN at or below this contributes 0.
    pub vpin_low: f64,
    /// VPIN at or above this contributes the full VPIN weight.
    pub vpin_high: f64,
    /// |normalised 1 s Binance OFI| needed for a directional trigger.
    pub dir_ofi_threshold: f64,
    /// |trade momentum| needed for a directional trigger (same sign as OFI).
    pub dir_momentum_threshold: f64,
    /// Extra half-spread multiplier of the hit side (1.0..=3.0).
    pub dir_widen_mult: f64,
    /// The hit side stays widened this long after the last trigger, then is restored.
    pub dir_hold_ms: u64,
}

impl Default for ToxicityConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_factor: 2.0,
            markout_ewma_alpha: 0.2,
            markout_decay_secs: 60.0,
            markout_ref_bps: 2.0,
            vpin_bucket_usd: 50_000.0,
            vpin_buckets: 20,
            vpin_low: 0.4,
            vpin_high: 0.8,
            dir_ofi_threshold: 1.0,
            dir_momentum_threshold: 0.5,
            dir_widen_mult: 1.5,
            dir_hold_ms: 3_000,
        }
    }
}

impl ToxicityConfig {
    /// Parses the `MM_TOXICITY_ENABLED` spelling (`true`/`false`/`1`/`0`).
    ///
    /// # Errors
    /// Returns a [`BotError::ConfigError`] for any other value.
    pub fn parse_enabled(s: &str) -> Result<bool, BotError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            other => Err(BotError::ConfigError(format!(
                "MM_TOXICITY_ENABLED must be true or false, got {other:?}"
            ))),
        }
    }

    /// Bounds of every key (checked even while disabled, so a typo cannot
    /// wait for the day the switch is flipped).
    ///
    /// # Errors
    /// Returns a [`BotError::ConfigError`] naming the first key out of range.
    pub fn validate(&self) -> Result<(), BotError> {
        let bad = |k: &str, r: &str| Err(BotError::ConfigError(format!("quoting.toxicity.{k} must be {r}")));
        if !(1.0..=5.0).contains(&self.max_factor) {
            return bad("max_factor", "in 1..=5");
        }
        if !(self.markout_ewma_alpha > 0.0 && self.markout_ewma_alpha <= 1.0) {
            return bad("markout_ewma_alpha", "in (0, 1]");
        }
        if !(1.0..=3600.0).contains(&self.markout_decay_secs) {
            return bad("markout_decay_secs", "in 1..=3600");
        }
        if !(0.1..=100.0).contains(&self.markout_ref_bps) {
            return bad("markout_ref_bps", "in 0.1..=100");
        }
        if !(100.0..=100_000_000.0).contains(&self.vpin_bucket_usd) {
            return bad("vpin_bucket_usd", "in 100..=100000000");
        }
        if !(2..=500).contains(&self.vpin_buckets) {
            return bad("vpin_buckets", "in 2..=500");
        }
        if !(self.vpin_low >= 0.0 && self.vpin_low < self.vpin_high && self.vpin_high <= 1.0) {
            return bad("vpin_low/vpin_high", "0 <= vpin_low < vpin_high <= 1");
        }
        if !(self.dir_ofi_threshold > 0.0 && self.dir_ofi_threshold <= 10.0) {
            return bad("dir_ofi_threshold", "in (0, 10]");
        }
        if !(self.dir_momentum_threshold > 0.0 && self.dir_momentum_threshold <= 1.0) {
            return bad("dir_momentum_threshold", "in (0, 1]");
        }
        if !(1.0..=3.0).contains(&self.dir_widen_mult) {
            return bad("dir_widen_mult", "in 1..=3");
        }
        if self.dir_hold_ms > 60_000 {
            return bad("dir_hold_ms", "in 0..=60000");
        }
        Ok(())
    }
}

/// `quoting.fair_value`: what the quotes are centred on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FairValueMode {
    /// The venue's own mid (default).
    #[default]
    Mid,
    /// The venue mid moved by the lead-venue size-weighted touch offset.
    Microprice,
}

impl FairValueMode {
    /// Parses the `MM_FAIR_VALUE` spelling (`mid` | `microprice`).
    ///
    /// # Errors
    /// Returns a [`BotError::ConfigError`] for any other value.
    pub fn parse(s: &str) -> Result<Self, BotError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mid" => Ok(Self::Mid),
            "microprice" => Ok(Self::Microprice),
            other => Err(BotError::ConfigError(format!(
                "fair_value must be mid or microprice, got {other:?}"
            ))),
        }
    }
}

impl QuotingConfig {
    /// Quote notional in USD for the given capital (`capital × quote_notional_pct`).
    #[must_use]
    pub fn quote_notional_usd(&self, capital_usd: Decimal) -> Decimal {
        capital_usd * self.quote_notional_pct
    }
}

/// Converts a USD amount to base-asset units at `mid`. Returns zero when `mid`
/// is not a valid positive price (no book yet), so callers never size or limit
/// an order from a missing price.
#[must_use]
pub fn usd_to_base(usd: Decimal, mid: Decimal) -> Decimal {
    if mid > Decimal::ZERO {
        usd / mid
    } else {
        Decimal::ZERO
    }
}

fn default_requote_threshold_bps() -> Decimal {
    Decimal::ONE
}

const fn default_max_quote_life_ms() -> u64 {
    30_000
}

fn default_max_venue_divergence_bps() -> Decimal {
    Decimal::from(25)
}

const fn default_min_requote_ms() -> u64 {
    100
}

const fn default_basis_halflife_s() -> f64 {
    30.0
}

const fn default_touch_margin_ticks() -> u32 {
    1
}

fn default_ofi_clip() -> Decimal {
    Decimal::from(3)
}

fn default_ofi_max_shift_bps() -> Decimal {
    Decimal::new(5, 1)
}

fn default_inventory_age_min_frac() -> Decimal {
    Decimal::new(5, 1)
}

#[derive(Debug, Clone, Deserialize)]
pub struct RiskConfig {
    /// Paper notional capital (USD) per pair: the base every limit is a
    /// fraction of, and the equity base for daily loss / drawdown.
    #[serde(default = "default_capital_usd")]
    pub capital_usd: Decimal,
    /// Max |net position| as a fraction of capital (converted to base units at
    /// the live mid).
    pub max_position_pct: Decimal,
    /// Daily loss kill limit as a fraction of capital.
    pub daily_loss_pct: Decimal,
    pub max_drawdown_pct: f64,
    /// Pre-trade price collar: max `|price - mid| / mid` of an order, in basis
    /// points. Must be > 0.
    #[serde(default = "default_price_collar_bps")]
    pub price_collar_bps: Decimal,
    /// Kill when every venue has been `Down` (no market data) for longer than
    /// this many seconds (R-13). Must be in 1..=3600.
    #[serde(default = "default_all_venues_down_kill_secs")]
    pub all_venues_down_kill_secs: u64,
    /// Max notional of one order as a fraction of `capital_usd` (R-26).
    /// Must be in (0, 1] and at least `quoting.quote_notional_pct`.
    #[serde(default = "default_max_order_notional_pct")]
    pub max_order_notional_pct: Decimal,
    /// Max resting orders on one venue (R-26). Must be in 2..=1000.
    #[serde(default = "default_max_open_orders_per_venue")]
    pub max_open_orders_per_venue: usize,
    /// Max resting orders across all venues (R-26); >= the per-venue cap.
    #[serde(default = "default_max_open_orders_total")]
    pub max_open_orders_total: usize,
    /// Max orders sent to one venue per `order_rate_window_secs` (R-26),
    /// kept below the venues' own limits.
    #[serde(default = "default_max_orders_per_window")]
    pub max_orders_per_window: usize,
    /// Length of the order-rate window in seconds. Must be in 1..=3600.
    #[serde(default = "default_order_rate_window_secs")]
    pub order_rate_window_secs: u64,
}

impl RiskConfig {
    /// Max |net position| in USD (`capital × max_position_pct`).
    #[must_use]
    pub fn max_position_usd(&self) -> Decimal {
        self.capital_usd * self.max_position_pct
    }

    /// Daily loss kill limit in USD (`capital × daily_loss_pct`).
    #[must_use]
    pub fn daily_loss_limit_usd(&self) -> Decimal {
        self.capital_usd * self.daily_loss_pct
    }

    /// The order-path caps for the risk manager (R-26).
    #[must_use]
    pub fn order_caps(&self) -> crate::risk::OrderCaps {
        crate::risk::OrderCaps {
            max_order_notional_pct: self.max_order_notional_pct,
            max_open_orders_per_venue: self.max_open_orders_per_venue,
            max_open_orders_total: self.max_open_orders_total,
            max_orders_per_window: self.max_orders_per_window,
            rate_window: std::time::Duration::from_secs(self.order_rate_window_secs),
        }
    }
}

/// Config keys removed by H-B11 (ETH-named, absolute limits) and what replaces
/// them. A config that still has one is rejected instead of silently ignored.
const REMOVED_KEYS: [(&str, &str); 3] = [
    ("risk.max_position_eth", "risk.max_position_pct (fraction of risk.capital_usd, e.g. 0.50)"),
    ("risk.daily_loss_limit_usd", "risk.daily_loss_pct (fraction of risk.capital_usd, e.g. 0.03)"),
    ("quoting.quote_size_eth", "quoting.quote_notional_pct (fraction of risk.capital_usd, e.g. 0.05)"),
];

fn reject_removed_keys(raw: &Config) -> Result<(), BotError> {
    for (old, new) in REMOVED_KEYS {
        if raw.get::<config::Value>(old).is_ok() {
            return Err(BotError::ConfigError(format!(
                "config key `{old}` was removed: limits are now capital-relative; use `{new}`"
            )));
        }
    }
    Ok(())
}

const fn default_all_venues_down_kill_secs() -> u64 {
    30
}

fn default_price_collar_bps() -> Decimal {
    Decimal::from(50)
}

/// Twice the default quote notional (5%): headroom for a regime size change.
fn default_max_order_notional_pct() -> Decimal {
    Decimal::new(10, 2)
}

const fn default_max_open_orders_per_venue() -> usize {
    6
}

const fn default_max_open_orders_total() -> usize {
    12
}

/// 4.5 orders/s per venue: under Binance spot's 50 orders / 10 s.
const fn default_max_orders_per_window() -> usize {
    45
}

const fn default_order_rate_window_secs() -> u64 {
    10
}

fn default_capital_usd() -> Decimal {
    Decimal::from(10_000)
}

#[derive(Debug, Clone, Deserialize)]
pub struct PaperFeesConfig {
    pub binance_maker_bps: Decimal,
    pub coinbase_maker_bps: Decimal,
    pub kraken_maker_bps: Decimal,
    /// Taker fees (S4-H01): not used by the post-only MM paper venues, read
    /// by the arbitrage research. Default 0 when absent.
    #[serde(default)]
    pub binance_taker_bps: Decimal,
    #[serde(default)]
    pub coinbase_taker_bps: Decimal,
    #[serde(default)]
    pub kraken_taker_bps: Decimal,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PaperLatencyConfig {
    pub binance_placement_ms: u64,
    pub binance_cancel_ms: u64,
    pub coinbase_placement_ms: u64,
    pub coinbase_cancel_ms: u64,
    pub kraken_placement_ms: u64,
    pub kraken_cancel_ms: u64,
    /// One-way market-data latency per venue (S4-H01), added by the paper
    /// venue to every placement and cancel. Default 0.
    #[serde(default)]
    pub binance_market_data_ms: u64,
    #[serde(default)]
    pub coinbase_market_data_ms: u64,
    #[serde(default)]
    pub kraken_market_data_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PaperConfig {
    /// `optimistic` (S2: first in queue) or `queue` (honest, S4-H01).
    #[serde(default)]
    pub fill_model: FillModel,
    pub fees: PaperFeesConfig,
    pub latency: PaperLatencyConfig,
}

impl PaperConfig {
    /// Latency and fee settings of one paper venue.
    #[must_use]
    pub fn venue_params(&self, venue: Venue) -> (LatencyConfig, FeeConfig) {
        let (l, f) = (&self.latency, &self.fees);
        let (placement_ms, cancel_ms, market_data_ms, maker_fee_bps) = match venue {
            Venue::Binance => (l.binance_placement_ms, l.binance_cancel_ms, l.binance_market_data_ms, f.binance_maker_bps),
            Venue::Coinbase => {
                (l.coinbase_placement_ms, l.coinbase_cancel_ms, l.coinbase_market_data_ms, f.coinbase_maker_bps)
            }
            Venue::Kraken => (l.kraken_placement_ms, l.kraken_cancel_ms, l.kraken_market_data_ms, f.kraken_maker_bps),
        };
        (LatencyConfig { placement_ms, cancel_ms, market_data_ms }, FeeConfig { maker_fee_bps })
    }

    /// The S2 paper model, kept to report the optimistic P&L next to the
    /// honest one (S4-H01): first in queue, maker fees 0 / 0.40 / 1.60 bps
    /// (percent values typed as bps), 5 / 12 / 20 ms, no market-data latency.
    pub fn set_optimistic(&mut self) {
        self.fill_model = FillModel::Optimistic;
        self.fees.binance_maker_bps = Decimal::ZERO;
        self.fees.coinbase_maker_bps = Decimal::new(40, 2);
        self.fees.kraken_maker_bps = Decimal::new(160, 2);
        let l = &mut self.latency;
        (l.binance_placement_ms, l.binance_cancel_ms, l.binance_market_data_ms) = (5, 5, 0);
        (l.coinbase_placement_ms, l.coinbase_cancel_ms, l.coinbase_market_data_ms) = (12, 12, 0);
        (l.kraken_placement_ms, l.kraken_cancel_ms, l.kraken_market_data_ms) = (20, 20, 0);
    }

    /// Paper realism overrides (S4-H01; empty = keep the file):
    /// `MM_PAPER_PROFILE=optimistic` (the S2 model, applied first),
    /// `MM_PAPER_FILL_MODEL=optimistic|queue`, `MM_PAPER_ORDER_LATENCY_MS`
    /// (placement and cancel, every venue), `MM_PAPER_MD_LATENCY_MS` (every
    /// venue), `MM_PAPER_MAKER_FEES_BPS=binance=7.5,coinbase=25,kraken=40`.
    ///
    /// # Errors
    /// Returns [`BotError::ConfigError`] on an unparsable value.
    pub fn apply_overrides(&mut self, get: &dyn Fn(&str) -> Option<String>) -> Result<(), BotError> {
        let bad = |k: &str, e: &dyn std::fmt::Display| BotError::ConfigError(format!("{k}: {e}"));
        if let Some(v) = get("MM_PAPER_PROFILE") {
            match v.to_ascii_lowercase().as_str() {
                "optimistic" => self.set_optimistic(),
                "honest" => {}
                other => return Err(bad("MM_PAPER_PROFILE", &format!("expected optimistic|honest, got {other:?}"))),
            }
        }
        if let Some(v) = get("MM_PAPER_FILL_MODEL") {
            self.fill_model = FillModel::parse(&v).map_err(|e| bad("MM_PAPER_FILL_MODEL", &e))?;
        }
        let l = &mut self.latency;
        if let Some(v) = get("MM_PAPER_ORDER_LATENCY_MS") {
            let ms = v.parse::<u64>().map_err(|e| bad("MM_PAPER_ORDER_LATENCY_MS", &e))?;
            (l.binance_placement_ms, l.binance_cancel_ms) = (ms, ms);
            (l.coinbase_placement_ms, l.coinbase_cancel_ms) = (ms, ms);
            (l.kraken_placement_ms, l.kraken_cancel_ms) = (ms, ms);
        }
        if let Some(v) = get("MM_PAPER_MD_LATENCY_MS") {
            let ms = v.parse::<u64>().map_err(|e| bad("MM_PAPER_MD_LATENCY_MS", &e))?;
            (l.binance_market_data_ms, l.coinbase_market_data_ms, l.kraken_market_data_ms) = (ms, ms, ms);
        }
        if let Some(v) = get("MM_PAPER_MAKER_FEES_BPS") {
            for pair in v.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                let (venue, bps) = pair
                    .split_once('=')
                    .ok_or_else(|| bad("MM_PAPER_MAKER_FEES_BPS", &format!("expected venue=bps, got {pair:?}")))?;
                let bps = bps.trim().parse::<Decimal>().map_err(|e| bad("MM_PAPER_MAKER_FEES_BPS", &e))?;
                match venue.trim().to_ascii_lowercase().as_str() {
                    "binance" => self.fees.binance_maker_bps = bps,
                    "coinbase" => self.fees.coinbase_maker_bps = bps,
                    "kraken" => self.fees.kraken_maker_bps = bps,
                    other => return Err(bad("MM_PAPER_MAKER_FEES_BPS", &format!("unknown venue {other:?}"))),
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PersistenceConfig {
    pub flush_interval_ms: u64,
    pub flush_max_rows: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RecorderConfig {
    #[serde(default = "default_recorder_enabled")]
    pub enabled: bool,
    /// Book snapshot cadence per venue.
    #[serde(default = "default_recorder_snapshot_ms")]
    pub snapshot_interval_ms: u64,
    /// Levels kept per side in a snapshot.
    #[serde(default = "default_recorder_depth")]
    pub depth: usize,
    /// Writer flush interval.
    #[serde(default = "default_recorder_flush_ms")]
    pub flush_interval_ms: u64,
    /// Writer flush batch size (rows).
    #[serde(default = "default_recorder_flush_rows")]
    pub flush_max_rows: usize,
    /// Bounded queue between the taps and the writer (rows).
    #[serde(default = "default_recorder_queue_cap")]
    pub queue_cap: usize,
}

fn default_recorder_enabled() -> bool {
    true
}
fn default_recorder_snapshot_ms() -> u64 {
    250
}
fn default_recorder_depth() -> usize {
    20
}
fn default_recorder_flush_ms() -> u64 {
    500
}
fn default_recorder_flush_rows() -> usize {
    1000
}
fn default_recorder_queue_cap() -> usize {
    8192
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self {
            enabled: default_recorder_enabled(),
            snapshot_interval_ms: default_recorder_snapshot_ms(),
            depth: default_recorder_depth(),
            flush_interval_ms: default_recorder_flush_ms(),
            flush_max_rows: default_recorder_flush_rows(),
            queue_cap: default_recorder_queue_cap(),
        }
    }
}

impl RecorderConfig {
    /// Range checks for the recorder keys (F-13).
    ///
    /// # Errors
    /// [`BotError::ConfigError`] naming the offending key.
    pub fn validate(&self) -> Result<(), BotError> {
        let bad = |msg: &str| Err(BotError::ConfigError(msg.to_string()));
        if !(50..=60_000).contains(&self.snapshot_interval_ms) {
            return bad("recorder.snapshot_interval_ms must be in 50..=60000");
        }
        if !(1..=100).contains(&self.depth) {
            return bad("recorder.depth must be in 1..=100");
        }
        if !(10..=60_000).contains(&self.flush_interval_ms) {
            return bad("recorder.flush_interval_ms must be in 10..=60000");
        }
        if !(1..=10_000).contains(&self.flush_max_rows) {
            return bad("recorder.flush_max_rows must be in 1..=10000");
        }
        if self.queue_cap < self.flush_max_rows {
            return bad("recorder.queue_cap must be >= recorder.flush_max_rows");
        }
        Ok(())
    }
}

/// Dashboard HTTP/WS server settings.
#[derive(Debug, Clone, Deserialize)]
pub struct DashboardConfig {
    pub host: String,
    pub port: u16,
    pub jwt_expiry_secs: u64,
    /// Browser origins allowed to call the control plane (CORS + `Origin`
    /// check on POST and `/ws`).
    #[serde(default = "default_allowed_origins")]
    pub allowed_origins: Vec<String>,
    /// Accepted `Host` header values (DNS-rebinding guard).
    #[serde(default = "default_allowed_hosts")]
    pub allowed_hosts: Vec<String>,
}

fn loopback_variants(scheme: &str, ports: &[u16]) -> Vec<String> {
    ["localhost", "127.0.0.1"]
        .iter()
        .flat_map(|h| ports.iter().map(move |p| format!("{scheme}{h}:{p}")))
        .collect()
}

fn default_allowed_origins() -> Vec<String> {
    loopback_variants("http://", &[3300, 8080, 8081])
}

fn default_allowed_hosts() -> Vec<String> {
    let mut hosts = loopback_variants("", &[3300, 8080, 8081]);
    hosts.extend(["[::1]:8080".to_string(), "[::1]:8081".to_string()]);
    hosts.extend(["bot:8080", "bot-btc:8080", "dashboard:3000"].map(String::from));
    hosts
}

#[derive(Debug, Clone, Deserialize)]
pub struct HealthConfig {
    pub snapshot_interval_secs: u64,
    pub latency_pause_threshold_ms: f64,
}

/// Trading alert rules (ALERT-01, `crate::trading_alerts`). They only inform:
/// no limit, order or risk decision reads them. `0` switches a rule off.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertsConfig {
    /// Share of the position limit in use that is "near" it (`0.80` = 80%).
    pub position_share: f64,
    /// Share of the daily-loss kill limit already lost that is "near" it.
    pub daily_loss_share: f64,
    /// A venue's order latency (`latency_p50_ms`) above this many milliseconds
    /// is slow. In paper mode it is the simulated latency of `paper.latency`
    /// (send plus market data).
    pub venue_latency_ms: f64,
    /// How long it must stay slow before the alert, in seconds.
    pub venue_latency_secs: u64,
    /// Minutes without any fill.
    pub no_fill_mins: u64,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            position_share: 0.80,
            daily_loss_share: 0.80,
            venue_latency_ms: 200.0,
            venue_latency_secs: 60,
            no_fill_mins: 30,
        }
    }
}

impl AlertsConfig {
    fn validate(&self) -> Result<(), BotError> {
        let bad = |key: &str, range: &str| Err(BotError::ConfigError(format!("alerts.{key} must be {range}")));
        if !(0.0..=1.0).contains(&self.position_share) {
            return bad("position_share", "in 0..=1");
        }
        if !(0.0..=1.0).contains(&self.daily_loss_share) {
            return bad("daily_loss_share", "in 0..=1");
        }
        if !(self.venue_latency_ms >= 0.0 && self.venue_latency_ms.is_finite()) {
            return bad("venue_latency_ms", ">= 0");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReconcilerConfig {
    pub interval_secs: u64,
    /// Consecutive audits an order may disagree between router and venue
    /// before the bot halts (R-29). Must be in 1..=100.
    #[serde(default = "default_mismatch_strikes")]
    pub mismatch_strikes: u32,
}

const fn default_mismatch_strikes() -> u32 {
    3
}

/// Order-execution backend selector (§2, §7). `Paper` (default) routes orders
/// to the simulated `PaperVenueClient`; `Live` routes to the real exchange
/// clients (requires the `live` build feature AND per-venue API credentials).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionMode {
    #[default]
    Paper,
    Live,
}

/// Execution configuration (§7). `mode` defaults to `paper` so an unconfigured
/// deployment can never accidentally trade live.
#[derive(Debug, Clone, Deserialize)]
pub struct ExecutionConfig {
    #[serde(default)]
    pub mode: ExecutionMode,
}

impl Default for ExecutionConfig {
    fn default() -> Self {
        Self {
            mode: ExecutionMode::Paper,
        }
    }
}

/// Per-venue live API credentials, loaded from environment (never `config.yaml`).
/// Each is `None` unless the corresponding `*_API_KEY`/`*_API_SECRET` env vars
/// are set. Required only when `execution.mode = live` for that venue.
#[derive(Debug, Clone, Default)]
pub struct LiveApiKeys {
    pub binance: Option<(String, String)>,
    /// `(api_key, api_secret, passphrase?)`.
    pub coinbase: Option<(String, String, Option<String>)>,
    pub kraken: Option<(String, String)>,
}

/// Secrets layered from environment variables (`.env`, SPEC §3, S-01).
#[derive(Debug, Clone, Deserialize)]
pub struct SecretsConfig {
    pub database_url: String,
    pub redis_url: String,
    pub auth_password_hash: String,
    pub jwt_secret: String,
    pub control_pin: String,
    /// Live exchange API keys (optional; populated from env in `load_secrets`).
    #[serde(skip)]
    pub live_keys: LiveApiKeys,
}

/// Boot-time strength check of the control-plane secrets (S-04). Returns the
/// weaknesses tolerated under `MM_DEV_INSECURE=1` (to be logged loudly), or an
/// error. `dev_insecure` is refused outright with `execution.mode: live`.
///
/// # Errors
/// [`BotError::ConfigError`] for a weak secret without `dev_insecure`, or any
/// `dev_insecure` use in live mode.
pub fn check_secrets(
    jwt_secret: &str,
    control_pin: &str,
    mode: ExecutionMode,
    dev_insecure: bool,
) -> Result<Vec<String>, BotError> {
    if dev_insecure && mode == ExecutionMode::Live {
        return Err(BotError::ConfigError(
            "MM_DEV_INSECURE=1 is never allowed with execution.mode: live".to_string(),
        ));
    }
    let mut weak = Vec::new();
    if let Some(why) = weak_jwt_secret(jwt_secret) {
        weak.push(format!("JWT_SECRET is weak: {why}"));
    }
    if let Some(why) = weak_control_pin(control_pin) {
        weak.push(format!("CONTROL_PIN is weak: {why}"));
    }
    if weak.is_empty() || dev_insecure {
        return Ok(weak);
    }
    Err(BotError::ConfigError(format!(
        "{}; set real values in .env (or MM_DEV_INSECURE=1 for local paper dev only)",
        weak.join("; ")
    )))
}

fn weak_jwt_secret(secret: &str) -> Option<&'static str> {
    let lower = secret.to_ascii_lowercase();
    if secret.len() < 32 {
        Some("shorter than 32 bytes")
    } else if lower.contains("change-me") || lower.contains("changeme") || lower.starts_with("dev-") {
        Some("a known dev/placeholder value")
    } else {
        None
    }
}

fn weak_control_pin(pin: &str) -> Option<&'static str> {
    let digits: Vec<u8> = pin.bytes().collect();
    if digits.len() < 6 {
        Some("shorter than 6 characters")
    } else if digits.iter().all(|d| *d == digits[0]) {
        Some("one repeated character")
    } else if matches!(pin, "123456" | "654321" | "012345" | "123123" | "121212") {
        Some("a trivial sequence")
    } else {
        None
    }
}

/// Top-level application configuration (ТЗ §3.4).
#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    pub trading: TradingConfig,
    #[serde(default)]
    pub execution: ExecutionConfig,
    pub market_data: MarketDataConfig,
    pub signals: SignalsConfig,
    pub regime: RegimeConfig,
    pub quoting: QuotingConfig,
    pub risk: RiskConfig,
    pub paper: PaperConfig,
    pub persistence: PersistenceConfig,
    #[serde(default)]
    pub recorder: RecorderConfig,
    pub dashboard: DashboardConfig,
    pub health: HealthConfig,
    pub reconciler: ReconcilerConfig,
    #[serde(default)]
    pub alerts: AlertsConfig,
    #[serde(skip)]
    pub secrets: Option<SecretsConfig>,
}

impl AppConfig {
    /// Loads configuration from `$CONFIG_PATH` (default
    /// `config/config.yaml`) merged with environment variables, then
    /// validates it.
    ///
    /// # Errors
    /// Returns [`BotError::ConfigError`] if the file is missing/malformed,
    /// required env vars are absent, or validation fails.
    pub fn load() -> Result<Self, BotError> {
        let config_path =
            std::env::var("CONFIG_PATH").unwrap_or_else(|_| DEFAULT_CONFIG_PATH.to_string());

        Self::load_from(&config_path)
    }

    /// Loads configuration from an explicit file path. Split out from
    /// [`AppConfig::load`] for testability.
    pub fn load_from(path: impl AsRef<Path>) -> Result<Self, BotError> {
        let path = path.as_ref();

        let builder = Config::builder().add_source(File::from(path).required(true));

        let raw = builder
            .build()
            .map_err(|e| BotError::ConfigError(format!("failed to load {}: {e}", path.display())))?;

        reject_removed_keys(&raw)?;

        let mut cfg: Self = raw
            .try_deserialize()
            .map_err(|e| BotError::ConfigError(format!("failed to parse config: {e}")))?;

        // Per-instance pair override (multi-pair, ADR): `MM_SYMBOL=BTC/USDT`
        // lets one image serve any pair. Venue-native spellings are derived
        // from the canonical `BASE/QUOTE` form.
        if let Ok(symbol) = std::env::var("MM_SYMBOL") {
            cfg.apply_symbol(&symbol)?;
        }

        // Per-instance A/B override (S2-T03): `MM_FAIR_VALUE`, `MM_OFI_ALPHA_BPS`.
        cfg.apply_fair_value_override(
            std::env::var("MM_FAIR_VALUE").ok().as_deref(),
            std::env::var("MM_OFI_ALPHA_BPS").ok().as_deref(),
        )?;
        // Per-instance A/B switch (S2-T02): `MM_TOXICITY_ENABLED=true|false`.
        if let Some(v) = std::env::var("MM_TOXICITY_ENABLED").ok().filter(|v| !v.trim().is_empty()) {
            cfg.quoting.toxicity.enabled = ToxicityConfig::parse_enabled(&v)?;
        }

        // Multi-variant paper A/B: knobs per instance (empty = keep the file).
        cfg.apply_variant_overrides(|k| std::env::var(k).ok())?;

        let secrets = Self::load_secrets()?;
        let dev_insecure = std::env::var("MM_DEV_INSECURE").is_ok_and(|v| v == "1");
        for warning in check_secrets(&secrets.jwt_secret, &secrets.control_pin, cfg.execution.mode, dev_insecure)? {
            tracing::warn!("MM_DEV_INSECURE=1: {warning}. NEVER use this outside local paper development");
        }
        cfg.secrets = Some(secrets);
        cfg.validate()?;
        Ok(cfg)
    }

    /// Per-instance overrides for the multi-variant paper A/B; `get` reads an
    /// env var, an empty or missing value keeps the file value:
    /// `MM_RECORDER_ENABLED=true|false`, `MM_INVENTORY_AGE_SECS`,
    /// `MM_INVENTORY_AGE_MIN_FRAC`, `MM_VENUE_SPREAD_OFFSET_BPS=kraken=2,coinbase=1`,
    /// `MM_EVENT_DRIVEN=true|false`, `MM_MIN_REQUOTE_MS`.
    /// Ranges are checked in `validate`.
    fn apply_variant_overrides(&mut self, get: impl Fn(&str) -> Option<String>) -> Result<(), BotError> {
        let get = |k: &str| get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let bad = |k: &str, e: &dyn std::fmt::Display| BotError::ConfigError(format!("{k}: {e}"));
        if let Some(v) = get("MM_RECORDER_ENABLED") {
            self.recorder.enabled = v.parse::<bool>().map_err(|e| bad("MM_RECORDER_ENABLED", &e))?;
        }
        if let Some(v) = get("MM_EVENT_DRIVEN") {
            self.quoting.event_driven = v.parse::<bool>().map_err(|e| bad("MM_EVENT_DRIVEN", &e))?;
        }
        self.apply_lead_overrides(&get)?;
        self.paper.apply_overrides(&get)?;
        if let Some(v) = get("MM_MIN_REQUOTE_MS") {
            self.quoting.min_requote_ms = v.parse::<u64>().map_err(|e| bad("MM_MIN_REQUOTE_MS", &e))?;
        }
        if let Some(v) = get("MM_INVENTORY_AGE_SECS") {
            self.quoting.inventory_age_secs = v.parse::<u64>().map_err(|e| bad("MM_INVENTORY_AGE_SECS", &e))?;
        }
        if let Some(v) = get("MM_INVENTORY_AGE_MIN_FRAC") {
            self.quoting.inventory_age_min_frac =
                v.parse::<Decimal>().map_err(|e| bad("MM_INVENTORY_AGE_MIN_FRAC", &e))?;
        }
        if let Some(v) = get("MM_VENUE_SPREAD_OFFSET_BPS") {
            for pair in v.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                let (venue, bps) = pair
                    .split_once('=')
                    .ok_or_else(|| bad("MM_VENUE_SPREAD_OFFSET_BPS", &format!("expected venue=bps, got {pair:?}")))?;
                let bps = bps.trim().parse::<Decimal>().map_err(|e| bad("MM_VENUE_SPREAD_OFFSET_BPS", &e))?;
                let off = &mut self.quoting.venue_spread_offset_bps;
                match venue.trim().to_ascii_lowercase().as_str() {
                    "binance" => off.binance = bps,
                    "coinbase" => off.coinbase = bps,
                    "kraken" => off.kraken = bps,
                    other => return Err(bad("MM_VENUE_SPREAD_OFFSET_BPS", &format!("unknown venue {other:?}"))),
                }
            }
        }
        Ok(())
    }

    /// Quoting A/B and backtest knobs. Lead venue (S3-E02/E03): `MM_LEAD_FAIR_VALUE`,
    /// `MM_BASIS_HALFLIFE_S`, `MM_LEAD_PULL`, `MM_PULL_MOVE_BPS`, `MM_PULL_WINDOW_MS`,
    /// `MM_PULL_CATCHUP_BPS`, `MM_PULL_MAX_MS`. Avellaneda-Stoikov (S3-T01): `MM_QUOTING_MODEL`,
    /// `MM_AS_GAMMA`, `MM_AS_TAU_S`, `MM_AS_MIN_SPREAD_BPS`, `MM_AS_VOL_HALFLIFE_S`. Tuning (S3-B04):
    /// `MM_BASE_SPREAD_BPS`, `MM_MAX_SKEW_BPS`, `MM_QUOTE_NOTIONAL_PCT`, `MM_REQUOTE_THRESHOLD_BPS`,
    /// `MM_MAX_QUOTE_LIFE_MS`.
    fn apply_lead_overrides(&mut self, get: &dyn Fn(&str) -> Option<String>) -> Result<(), BotError> {
        fn parse<T: std::str::FromStr>(k: &str, v: &str) -> Result<T, BotError>
        where
            T::Err: std::fmt::Display,
        {
            v.parse::<T>().map_err(|e| BotError::ConfigError(format!("{k}: {e}")))
        }
        let q = &mut self.quoting;
        if let Some(v) = get("MM_LEAD_FAIR_VALUE") {
            q.lead_fair_value = parse("MM_LEAD_FAIR_VALUE", &v)?;
        }
        if let Some(v) = get("MM_BASIS_HALFLIFE_S") {
            q.basis_halflife_s = parse("MM_BASIS_HALFLIFE_S", &v)?;
        }
        if let Some(v) = get("MM_LEAD_PULL") {
            q.lead_pull.enabled = parse("MM_LEAD_PULL", &v)?;
        }
        if let Some(v) = get("MM_PULL_MOVE_BPS") {
            q.lead_pull.pull_move_bps = parse("MM_PULL_MOVE_BPS", &v)?;
        }
        if let Some(v) = get("MM_PULL_WINDOW_MS") {
            q.lead_pull.pull_window_ms = parse("MM_PULL_WINDOW_MS", &v)?;
        }
        if let Some(v) = get("MM_PULL_CATCHUP_BPS") {
            q.lead_pull.pull_catchup_bps = parse("MM_PULL_CATCHUP_BPS", &v)?;
        }
        if let Some(v) = get("MM_PULL_MAX_MS") {
            q.lead_pull.pull_max_ms = parse("MM_PULL_MAX_MS", &v)?;
        }
        // S3-T01 Avellaneda-Stoikov knobs.
        if let Some(v) = get("MM_QUOTING_MODEL") {
            q.model = QuotingModel::parse(&v).map_err(|e| BotError::ConfigError(format!("MM_QUOTING_MODEL: {e}")))?;
        }
        if let Some(v) = get("MM_AS_GAMMA") {
            q.risk_aversion_gamma = parse("MM_AS_GAMMA", &v)?;
        }
        if let Some(v) = get("MM_AS_TAU_S") {
            q.avellaneda.tau_s = parse("MM_AS_TAU_S", &v)?;
        }
        if let Some(v) = get("MM_AS_MIN_SPREAD_BPS") {
            q.avellaneda.min_spread_bps = parse("MM_AS_MIN_SPREAD_BPS", &v)?;
        }
        if let Some(v) = get("MM_AS_VOL_HALFLIFE_S") {
            q.avellaneda.vol_halflife_s = parse("MM_AS_VOL_HALFLIFE_S", &v)?;
        }
        // S3-B04 tuning knobs (backtest grid, A/B instances).
        if let Some(v) = get("MM_BASE_SPREAD_BPS") {
            q.base_spread_bps = parse("MM_BASE_SPREAD_BPS", &v)?;
        }
        if let Some(v) = get("MM_MAX_SKEW_BPS") {
            q.max_skew_bps = parse("MM_MAX_SKEW_BPS", &v)?;
        }
        if let Some(v) = get("MM_QUOTE_NOTIONAL_PCT") {
            q.quote_notional_pct = parse("MM_QUOTE_NOTIONAL_PCT", &v)?;
        }
        if let Some(v) = get("MM_REQUOTE_THRESHOLD_BPS") {
            q.requote_threshold_bps = parse("MM_REQUOTE_THRESHOLD_BPS", &v)?;
        }
        if let Some(v) = get("MM_MAX_QUOTE_LIFE_MS") {
            q.max_quote_life_ms = parse("MM_MAX_QUOTE_LIFE_MS", &v)?;
        }
        Ok(())
    }

    /// Overrides `quoting.fair_value` / `quoting.ofi_alpha_bps` (empty = keep
    /// the file value). Validation of the range happens in `validate`.
    fn apply_fair_value_override(&mut self, fair_value: Option<&str>, alpha: Option<&str>) -> Result<(), BotError> {
        if let Some(v) = fair_value.filter(|v| !v.trim().is_empty()) {
            self.quoting.fair_value = FairValueMode::parse(v)?;
        }
        if let Some(a) = alpha.filter(|a| !a.trim().is_empty()) {
            self.quoting.ofi_alpha_bps = a
                .trim()
                .parse::<Decimal>()
                .map_err(|e| BotError::ConfigError(format!("MM_OFI_ALPHA_BPS must be a decimal: {e}")))?;
        }
        Ok(())
    }

    /// Overrides the trading pair from a canonical `BASE/QUOTE` symbol (e.g.
    /// `"BTC/USDT"`), deriving each venue's native spelling:
    /// Binance = no separator (`BTCUSDT`), Coinbase = dash (`BTC-USDT`),
    /// Kraken = slash (`BTC/USDT`). Returns an error if `symbol` is not
    /// `BASE/QUOTE`.
    fn apply_symbol(&mut self, symbol: &str) -> Result<(), BotError> {
        let parts: Vec<&str> = symbol.split('/').collect();
        if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
            return Err(BotError::ConfigError(format!(
                "MM_SYMBOL must be BASE/QUOTE (e.g. ETH/USDT), got {symbol:?}"
            )));
        }
        let (base, quote) = (parts[0].to_uppercase(), parts[1].to_uppercase());
        self.trading.symbol = format!("{base}/{quote}");
        self.trading.symbols.binance = format!("{base}{quote}");
        self.trading.symbols.coinbase = format!("{base}-{quote}");
        self.trading.symbols.kraken = format!("{base}/{quote}");
        Ok(())
    }

    /// Loads the [`SecretsConfig`] from environment variables.
    fn load_secrets() -> Result<SecretsConfig, BotError> {
        let env_source = Environment::default();
        let env_config = Config::builder()
            .add_source(env_source)
            .build()
            .map_err(|e| BotError::ConfigError(format!("failed to read environment: {e}")))?;

        let database_url = env_config
            .get_string("database_url")
            .map_err(|_| BotError::ConfigError("DATABASE_URL is required".into()))?;
        let redis_url = env_config
            .get_string("redis_url")
            .map_err(|_| BotError::ConfigError("REDIS_URL is required".into()))?;
        let auth_password_hash = env_config
            .get_string("auth_password_hash")
            .map_err(|_| BotError::ConfigError("AUTH_PASSWORD_HASH is required".into()))?;
        let jwt_secret = env_config
            .get_string("jwt_secret")
            .map_err(|_| BotError::ConfigError("JWT_SECRET is required".into()))?;
        let control_pin = env_config
            .get_string("control_pin")
            .map_err(|_| BotError::ConfigError("CONTROL_PIN is required".into()))?;

        // Live API keys are optional — only needed when execution.mode = live.
        let opt = |key: &str| env_config.get_string(key).ok();
        let pair = |k: &str, s: &str| -> Option<(String, String)> {
            match (opt(k), opt(s)) {
                (Some(key), Some(secret)) => Some((key, secret)),
                _ => None,
            }
        };
        let live_keys = LiveApiKeys {
            binance: pair("binance_api_key", "binance_api_secret"),
            coinbase: match (opt("coinbase_api_key"), opt("coinbase_api_secret")) {
                (Some(key), Some(secret)) => Some((key, secret, opt("coinbase_api_passphrase"))),
                _ => None,
            },
            kraken: pair("kraken_api_key", "kraken_api_secret"),
        };

        Ok(SecretsConfig {
            database_url,
            redis_url,
            auth_password_hash,
            jwt_secret,
            control_pin,
            live_keys,
        })
    }

    /// Returns the loaded secrets, or [`BotError::ConfigError`] if
    /// [`AppConfig::load_from`] has not populated them yet (should not
    /// happen for configs returned by `load`/`load_from`).
    pub fn secrets(&self) -> Result<&SecretsConfig, BotError> {
        self.secrets
            .as_ref()
            .ok_or_else(|| BotError::ConfigError("secrets not loaded".to_string()))
    }

    /// Validates cross-field invariants not expressible via `serde`.
    /// (secrets strength is checked in `load_from` via [`check_secrets`])
    /// Range checks for the order-path keys (R-25, R-26, R-29).
    fn validate_order_path(&self) -> Result<(), BotError> {
        let in_unit = |v: Decimal| v > Decimal::ZERO && v <= Decimal::ONE;
        if !in_unit(self.risk.max_order_notional_pct) {
            return Err(BotError::ConfigError(
                "risk.max_order_notional_pct must be in (0, 1]".to_string(),
            ));
        }
        if self.quoting.quote_notional_pct > self.risk.max_order_notional_pct {
            return Err(BotError::ConfigError(
                "quoting.quote_notional_pct must be <= risk.max_order_notional_pct (one quote would exceed the per-order cap)"
                    .to_string(),
            ));
        }
        if !(2..=1000).contains(&self.risk.max_open_orders_per_venue) {
            return Err(BotError::ConfigError(
                "risk.max_open_orders_per_venue must be in 2..=1000".to_string(),
            ));
        }
        if self.risk.max_open_orders_total < self.risk.max_open_orders_per_venue {
            return Err(BotError::ConfigError(
                "risk.max_open_orders_total must be >= risk.max_open_orders_per_venue".to_string(),
            ));
        }
        if !(1..=100_000).contains(&self.risk.max_orders_per_window) {
            return Err(BotError::ConfigError(
                "risk.max_orders_per_window must be in 1..=100000".to_string(),
            ));
        }
        if !(1..=3600).contains(&self.risk.order_rate_window_secs) {
            return Err(BotError::ConfigError(
                "risk.order_rate_window_secs must be in 1..=3600".to_string(),
            ));
        }
        self.quoting.toxicity.validate()?;
        // Not an error: the engine clamps to the collar (S2R-03). Warn so the
        // coupling is visible in the log at startup.
        if self.quoting.toxicity.enabled {
            let worst = self.worst_case_quote_distance_bps();
            let limit = shared_core::math::to_f64(self.risk.price_collar_bps) * 0.9;
            if worst > limit {
                tracing::warn!(
                    worst_case_bps = worst,
                    collar_use_bps = limit,
                    "toxicity widening can exceed 0.9 x risk.price_collar_bps; the quoting engine clamps the distance to it"
                );
            }
        }
        if !(Decimal::ZERO..=Decimal::ONE).contains(&self.quoting.ofi_alpha_bps) {
            return Err(BotError::ConfigError(
                "quoting.ofi_alpha_bps must be in 0..=1".to_string(),
            ));
        }
        if self.quoting.ofi_clip <= Decimal::ZERO || self.quoting.ofi_clip > Decimal::from(10) {
            return Err(BotError::ConfigError(
                "quoting.ofi_clip must be in (0, 10]".to_string(),
            ));
        }
        if !(Decimal::ZERO..=Decimal::from(2)).contains(&self.quoting.ofi_max_shift_bps) {
            return Err(BotError::ConfigError(
                "quoting.ofi_max_shift_bps must be in 0..=2".to_string(),
            ));
        }
        let off = &self.quoting.venue_spread_offset_bps;
        if [off.binance, off.coinbase, off.kraken]
            .iter()
            .any(|v| !(Decimal::ZERO..=Decimal::from(20)).contains(v))
        {
            return Err(BotError::ConfigError(
                "quoting.venue_spread_offset_bps values must be in 0..=20".to_string(),
            ));
        }
        if !(10..=10_000).contains(&self.quoting.min_requote_ms) {
            return Err(BotError::ConfigError(
                "quoting.min_requote_ms must be in 10..=10000".to_string(),
            ));
        }
        self.validate_lead()?;
        self.validate_avellaneda()?;
        if self.quoting.inventory_age_secs > 86_400 {
            return Err(BotError::ConfigError(
                "quoting.inventory_age_secs must be in 0..=86400".to_string(),
            ));
        }
        if self.quoting.inventory_age_min_frac <= Decimal::ZERO || self.quoting.inventory_age_min_frac > Decimal::ONE {
            return Err(BotError::ConfigError(
                "quoting.inventory_age_min_frac must be in (0, 1]".to_string(),
            ));
        }
        if self.quoting.touch_margin_ticks > 20 {
            return Err(BotError::ConfigError(
                "quoting.touch_margin_ticks must be in 0..=20".to_string(),
            ));
        }
        if !(1..=100).contains(&self.reconciler.mismatch_strikes) {
            return Err(BotError::ConfigError(
                "reconciler.mismatch_strikes must be in 1..=100".to_string(),
            ));
        }
        Ok(())
    }

    /// Ranges of the lead-venue knobs (S3-E02/E03).
    fn validate_lead(&self) -> Result<(), BotError> {
        let q = &self.quoting;
        let p = &q.lead_pull;
        let bad = |m: &str| Err(BotError::ConfigError(m.to_string()));
        if !(0.5..=3_600.0).contains(&q.basis_halflife_s) {
            return bad("quoting.basis_halflife_s must be in 0.5..=3600");
        }
        if !(Decimal::new(1, 1)..=Decimal::from(50)).contains(&p.pull_move_bps) {
            return bad("quoting.lead_pull.pull_move_bps must be in 0.1..=50");
        }
        if !(50..=5_000).contains(&p.pull_window_ms) {
            return bad("quoting.lead_pull.pull_window_ms must be in 50..=5000");
        }
        if !(Decimal::ZERO..=Decimal::from(20)).contains(&p.pull_catchup_bps) {
            return bad("quoting.lead_pull.pull_catchup_bps must be in 0..=20");
        }
        if !(100..=30_000).contains(&p.pull_max_ms) {
            return bad("quoting.lead_pull.pull_max_ms must be in 100..=30000");
        }
        Ok(())
    }

    /// Ranges of `quoting.model: as` (S3-T01); checked whatever the model.
    fn validate_avellaneda(&self) -> Result<(), BotError> {
        let q = &self.quoting;
        let a = &q.avellaneda;
        let bad = |m: &str| Err(BotError::ConfigError(m.to_string()));
        if q.model == QuotingModel::As && !(q.risk_aversion_gamma > 0.0 && q.risk_aversion_gamma <= 10.0) {
            return bad("quoting.risk_aversion_gamma must be in (0, 10] for model as");
        }
        if !(1.0..=3_600.0).contains(&a.tau_s) {
            return bad("quoting.avellaneda.tau_s must be in 1..=3600");
        }
        if !(1.0..=3_600.0).contains(&a.vol_halflife_s) {
            return bad("quoting.avellaneda.vol_halflife_s must be in 1..=3600");
        }
        let k = a.k_per_bps;
        if [k.binance, k.coinbase, k.kraken].iter().any(|v| !(*v > 0.0 && *v <= 20.0)) {
            return bad("quoting.avellaneda.k_per_bps values must be in (0, 20]");
        }
        if !(a.min_spread_bps >= 0.0 && a.min_spread_bps <= a.max_spread_bps && a.max_spread_bps <= 200.0) {
            return bad("quoting.avellaneda spreads must satisfy 0 <= min_spread_bps <= max_spread_bps <= 200");
        }
        Ok(())
    }

    /// Worst-case distance (bps) of a quote from the fair value when every
    /// widening stacks: base half-spread x largest regime multiplier x
    /// toxicity `max_factor` x `dir_widen_mult`, plus the full inventory skew.
    #[must_use]
    pub fn worst_case_quote_distance_bps(&self) -> f64 {
        let m = &self.regime.multipliers;
        let max_regime = m.ranging.spread_mult.max(m.trending.spread_mult).max(m.chaotic.spread_mult).max(1.0);
        let t = &self.quoting.toxicity;
        let half = shared_core::math::to_f64(self.quoting.base_spread_bps) / 2.0;
        half * max_regime * t.max_factor.max(1.0) * t.dir_widen_mult.max(1.0)
            + shared_core::math::to_f64(self.quoting.max_skew_bps)
    }

    fn validate(&self) -> Result<(), BotError> {
        let in_unit = |v: Decimal| v > Decimal::ZERO && v <= Decimal::ONE;
        self.alerts.validate()?;
        if self.risk.capital_usd <= Decimal::ZERO {
            return Err(BotError::ConfigError("risk.capital_usd must be > 0".to_string()));
        }
        if !in_unit(self.risk.max_position_pct) {
            return Err(BotError::ConfigError(
                "risk.max_position_pct must be in (0, 1]".to_string(),
            ));
        }
        if !in_unit(self.risk.daily_loss_pct) {
            return Err(BotError::ConfigError(
                "risk.daily_loss_pct must be in (0, 1]".to_string(),
            ));
        }
        if self.risk.price_collar_bps <= Decimal::ZERO {
            return Err(BotError::ConfigError("risk.price_collar_bps must be > 0".to_string()));
        }
        if !(1..=3600).contains(&self.risk.all_venues_down_kill_secs) {
            return Err(BotError::ConfigError(
                "risk.all_venues_down_kill_secs must be in 1..=3600".to_string(),
            ));
        }
        // R-19: 0 used to validate and kill on the first dip.
        if !(self.risk.max_drawdown_pct > 0.0 && self.risk.max_drawdown_pct <= 1.0) {
            return Err(BotError::ConfigError(
                "risk.max_drawdown_pct must be in (0.0, 1.0]".to_string(),
            ));
        }
        if self.quoting.cycle_interval_ms == 0 {
            return Err(BotError::ConfigError(
                "quoting.cycle_interval_ms must be > 0".to_string(),
            ));
        }
        if !in_unit(self.quoting.quote_notional_pct) {
            return Err(BotError::ConfigError(
                "quoting.quote_notional_pct must be in (0, 1]".to_string(),
            ));
        }
        if self.quoting.quote_notional_pct > self.risk.max_position_pct {
            return Err(BotError::ConfigError(
                "quoting.quote_notional_pct must be <= risk.max_position_pct (one quote would exceed the position limit)"
                    .to_string(),
            ));
        }
        self.validate_order_path()?;
        if self.market_data.max_venue_divergence_bps < Decimal::ZERO {
            return Err(BotError::ConfigError(
                "market_data.max_venue_divergence_bps must be >= 0".to_string(),
            ));
        }
        if self.market_data.orderbook_depth == 0 {
            return Err(BotError::ConfigError(
                "market_data.orderbook_depth must be > 0".to_string(),
            ));
        }
        if self.market_data.reconnect.initial_backoff_secs == 0 {
            return Err(BotError::ConfigError(
                "market_data.reconnect.initial_backoff_secs must be > 0".to_string(),
            ));
        }
        if self.market_data.reconnect.max_backoff_secs < self.market_data.reconnect.initial_backoff_secs {
            return Err(BotError::ConfigError(
                "market_data.reconnect.max_backoff_secs must be >= initial_backoff_secs".to_string(),
            ));
        }
        if self.dashboard.port == 0 {
            return Err(BotError::ConfigError(
                "dashboard.port must be > 0".to_string(),
            ));
        }
        self.signals.validate()?;
        self.recorder.validate()?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;

    use super::*;

    /// Minimal stand-in for `tempfile` (not a workspace dependency): writes
    /// to a uniquely-named file in `std::env::temp_dir()` and removes it on
    /// drop.
    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new(contents: &str) -> Self {
            let mut path = std::env::temp_dir();
            path.push(format!("mm_bot_config_test_{}.yaml", uuid::Uuid::new_v4()));
            let mut f = fs::File::create(&path).expect("create temp config");
            f.write_all(contents.as_bytes()).expect("write temp config");
            Self { path }
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    const VALID_YAML: &str = r#"
trading:
  symbol: "ETH/USDC"
  symbols:
    binance: "ETHUSDC"
    coinbase: "ETH-USDC"
    kraken: "ETH/USDC"
market_data:
  stale_threshold_ms: 500
  orderbook_depth: 20
  tape_window_secs: 300
  reconnect:
    initial_backoff_secs: 1
    max_backoff_secs: 60
    degraded_after_attempts: 5
    down_after_attempts: 10
signals:
  cum_delta_window_secs: 60
  ofi_levels: 5
  momentum_window_trades: 100
  vol_window_size: 120
  vol_sample_interval_secs: 1.0
  large_print_threshold_eth: "10"
  large_print_tail_window_secs: 60
  large_print_tail_threshold: 3
regime:
  chaotic_vol_threshold: 0.8
  trending_momentum_threshold: 0.7
  min_confidence: 0.5
  max_confidence: 1.0
  multipliers:
    ranging: { spread_mult: 1.0, size_mult: 1.0 }
    trending: { spread_mult: 1.5, size_mult: 0.7 }
    chaotic: { spread_mult: 2.5, size_mult: 0.4 }
quoting:
  cycle_interval_ms: 500
  base_spread_bps: "10"
  max_skew_bps: "25"
  quote_notional_pct: "0.05"
  risk_aversion_gamma: 0.1
risk:
  capital_usd: "10000"
  max_position_pct: "0.50"
  daily_loss_pct: "0.03"
  max_drawdown_pct: 0.2
paper:
  fees:
    binance_maker_bps: "0.0"
    coinbase_maker_bps: "0.40"
    kraken_maker_bps: "1.60"
  latency:
    binance_placement_ms: 5
    binance_cancel_ms: 5
    coinbase_placement_ms: 12
    coinbase_cancel_ms: 12
    kraken_placement_ms: 20
    kraken_cancel_ms: 20
persistence:
  flush_interval_ms: 100
  flush_max_rows: 500
dashboard:
  host: "0.0.0.0"
  port: 8080
  jwt_expiry_secs: 3600
health:
  snapshot_interval_secs: 5
  latency_pause_threshold_ms: 200
reconciler:
  interval_secs: 5
"#;

    #[test]
    fn alert_thresholds_default_and_are_range_checked() {
        let load = |yaml: &str| {
            std::env::set_var("DATABASE_URL", "postgres://test");
            std::env::set_var("REDIS_URL", "redis://test");
            std::env::set_var("AUTH_PASSWORD_HASH", "hash");
            std::env::set_var("JWT_SECRET", "qZ7mK2vX9pL4wR8nT1bY6cH3dF5gJ0sA");
            std::env::set_var("CONTROL_PIN", "482916");
            AppConfig::load_from(&TempFile::new(yaml).path)
        };
        assert_eq!(load(VALID_YAML).expect("no section").alerts, AlertsConfig::default());
        let cfg = load(&format!("{VALID_YAML}alerts:\n  no_fill_mins: 5\n")).expect("one key");
        assert_eq!(cfg.alerts, AlertsConfig { no_fill_mins: 5, ..AlertsConfig::default() });
        for bad in ["position_share: 1.5", "daily_loss_share: -0.1", "venue_latency_ms: -1", "no_fil_mins: 5"] {
            assert!(load(&format!("{VALID_YAML}alerts:\n  {bad}\n")).is_err(), "{bad}");
        }
    }

    #[test]
    fn loads_valid_config_with_env_secrets() {
        std::env::set_var("DATABASE_URL", "postgres://test");
        std::env::set_var("REDIS_URL", "redis://test");
        std::env::set_var("AUTH_PASSWORD_HASH", "hash");
        std::env::set_var("JWT_SECRET", "qZ7mK2vX9pL4wR8nT1bY6cH3dF5gJ0sA");
        std::env::set_var("CONTROL_PIN", "482916");

        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");

        assert_eq!(cfg.trading.symbol, "ETH/USDC");
        assert_eq!(cfg.trading.symbols.for_venue(Venue::Binance), "ETHUSDC");
        // H-B11: limits are fractions of capital, in USD first.
        assert_eq!(cfg.risk.capital_usd, Decimal::from(10_000));
        assert_eq!(cfg.risk.max_position_usd(), Decimal::from(5_000));
        assert_eq!(cfg.risk.daily_loss_limit_usd(), Decimal::from(300));
        assert_eq!(cfg.quoting.quote_notional_usd(cfg.risk.capital_usd), Decimal::from(500));
        assert!(cfg.secrets().is_ok());
    }

    fn set_env() {
        std::env::set_var("DATABASE_URL", "postgres://test");
        std::env::set_var("REDIS_URL", "redis://test");
        std::env::set_var("AUTH_PASSWORD_HASH", "hash");
        std::env::set_var("JWT_SECRET", "qZ7mK2vX9pL4wR8nT1bY6cH3dF5gJ0sA");
        std::env::set_var("CONTROL_PIN", "482916");
    }

    fn load_err(yaml: &str) -> String {
        set_env();
        let file = TempFile::new(yaml);
        match AppConfig::load_from(&file.path) {
            Ok(_) => panic!("config unexpectedly loaded"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn rejects_non_positive_or_oversized_fractions() {
        for (from, to) in [
            ("max_position_pct: \"0.50\"", "max_position_pct: \"0\""),
            ("max_position_pct: \"0.50\"", "max_position_pct: \"1.5\""),
            ("daily_loss_pct: \"0.03\"", "daily_loss_pct: \"0\""),
            ("daily_loss_pct: \"0.03\"", "daily_loss_pct: \"1.2\""),
            ("quote_notional_pct: \"0.05\"", "quote_notional_pct: \"0\""),
            ("capital_usd: \"10000\"", "capital_usd: \"0\""),
        ] {
            let err = load_err(&VALID_YAML.replace(from, to));
            assert!(err.contains("must be"), "{to}: {err}");
        }
    }

    #[test]
    fn default_stacked_widening_exceeds_the_collar_so_the_engine_clamp_is_needed() {
        // S2R-03: 10/2 bps x chaotic 2.5 x max_factor 2 x dir 1.5 + skew 25 = 62.5 bps > 50.
        set_env();
        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        assert!((cfg.worst_case_quote_distance_bps() - 62.5).abs() < 1e-9);
        assert!(cfg.worst_case_quote_distance_bps() > 0.9 * 50.0);
    }

    #[test]
    fn vol_sampling_defaults_to_update_and_time_needs_an_interval() {
        set_env();
        let load = |yaml: &str| AppConfig::load_from(&TempFile::new(yaml).path);
        assert_eq!(load(VALID_YAML).expect("load").signals.vol_sampling, VolSampling::Update);

        let interval = "vol_sample_interval_secs: 1.0";
        let time = VALID_YAML.replace(interval, &format!("{interval}\n  vol_sampling: time"));
        assert_eq!(load(&time).expect("load").signals.vol_sampling, VolSampling::Time);
        for (from, to) in [(interval, "vol_sample_interval_secs: 0.0"), ("vol_window_size: 120", "vol_window_size: 1")] {
            let err = load_err(&time.replace(from, to));
            assert!(err.contains(from.split(':').next().unwrap()), "{to}: {err}");
            assert!(load(&VALID_YAML.replace(from, to)).is_ok(), "{to}: the default mode never checked it");
        }
        assert!(load(&time.replace("vol_sampling: time", "vol_sampling: tick")).is_err());
    }

    #[test]
    fn price_collar_defaults_to_50_bps_and_must_be_positive() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        assert_eq!(cfg.risk.price_collar_bps, Decimal::from(50));

        let with = |v: &str| VALID_YAML.replace("max_drawdown_pct: 0.2
", &format!("max_drawdown_pct: 0.2
  price_collar_bps: \"{v}\"
"));
        let file = TempFile::new(&with("25"));
        assert_eq!(AppConfig::load_from(&file.path).expect("load").risk.price_collar_bps, Decimal::from(25));
        for bad in ["0", "-5"] {
            let err = load_err(&with(bad));
            assert!(err.contains("price_collar_bps must be > 0"), "{bad}: {err}");
        }
    }

    #[test]
    fn recorder_defaults_on_and_validates_ranges() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        assert!(cfg.recorder.enabled);
        assert_eq!(cfg.recorder.snapshot_interval_ms, 250);
        assert_eq!(cfg.recorder.depth, 20);
        assert_eq!(cfg.recorder.flush_interval_ms, 500);
        assert_eq!(cfg.recorder.flush_max_rows, 1000);

        let with = |kv: &str| format!("{VALID_YAML}\nrecorder:\n  {kv}\n");
        let file = TempFile::new(&with("enabled: false"));
        assert!(!AppConfig::load_from(&file.path).expect("load").recorder.enabled);

        for (kv, key) in [
            ("snapshot_interval_ms: 0", "snapshot_interval_ms"),
            ("snapshot_interval_ms: 10", "snapshot_interval_ms"),
            ("depth: 0", "depth"),
            ("depth: 500", "depth"),
            ("flush_interval_ms: 0", "flush_interval_ms"),
            ("flush_max_rows: 0", "flush_max_rows"),
            ("queue_cap: 10", "queue_cap"),
        ] {
            let err = load_err(&with(kv));
            assert!(err.contains(&format!("recorder.{key}")), "{kv}: {err}");
        }
    }

    #[test]
    fn all_venues_down_kill_defaults_to_30s_and_must_be_in_range() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        assert_eq!(cfg.risk.all_venues_down_kill_secs, 30);

        let with = |v: &str| VALID_YAML.replace("max_drawdown_pct: 0.2\n", &format!("max_drawdown_pct: 0.2\n  all_venues_down_kill_secs: {v}\n"));
        let file = TempFile::new(&with("90"));
        assert_eq!(AppConfig::load_from(&file.path).expect("load").risk.all_venues_down_kill_secs, 90);
        for bad in ["0", "3601"] {
            let err = load_err(&with(bad));
            assert!(err.contains("all_venues_down_kill_secs must be in 1..=3600"), "{bad}: {err}");
        }
    }

    #[test]
    fn rejects_quote_larger_than_max_position() {
        let err = load_err(&VALID_YAML.replace("quote_notional_pct: \"0.05\"", "quote_notional_pct: \"0.6\""));
        assert!(err.contains("quote_notional_pct"), "{err}");
    }

    #[test]
    fn removed_eth_named_keys_give_a_clear_error() {
        // H-B11: the old ETH-named keys must not be silently ignored.
        for (section_line, old_key, new_key) in [
            ("risk:\n", "max_position_eth: \"2.0\"", "risk.max_position_pct"),
            ("risk:\n", "daily_loss_limit_usd: \"200\"", "risk.daily_loss_pct"),
            ("quoting:\n", "quote_size_eth: \"0.65\"", "quoting.quote_notional_pct"),
        ] {
            let yaml = VALID_YAML.replace(section_line, &format!("{section_line}  {old_key}\n"));
            let err = load_err(&yaml);
            let key_name = old_key.split(':').next().unwrap();
            assert!(err.contains(key_name), "{err}");
            assert!(err.contains("removed"), "{err}");
            assert!(err.contains(new_key), "{err}");
        }
    }

    #[test]
    fn usd_to_base_converts_at_the_live_mid_for_any_pair() {
        // BTC-ish mid: $500 quote ~ 0.00833 BTC, $5000 max position ~ 0.0833 BTC
        let btc_mid = Decimal::from(60_000);
        assert_eq!(usd_to_base(Decimal::from(500), btc_mid).round_dp(5), Decimal::new(833, 5));
        assert_eq!(usd_to_base(Decimal::from(5_000), btc_mid).round_dp(4), Decimal::new(833, 4));
        // ETH-ish mid: $500 ~ 0.1667 ETH, $5000 ~ 1.6667 ETH
        let eth_mid = Decimal::from(3_000);
        assert_eq!(usd_to_base(Decimal::from(500), eth_mid).round_dp(4), Decimal::new(1667, 4));
        assert_eq!(usd_to_base(Decimal::from(5_000), eth_mid).round_dp(4), Decimal::new(16667, 4));
    }

    #[test]
    fn usd_to_base_is_zero_without_a_valid_mid() {
        assert_eq!(usd_to_base(Decimal::from(500), Decimal::ZERO), Decimal::ZERO);
        assert_eq!(usd_to_base(Decimal::from(500), Decimal::from(-1)), Decimal::ZERO);
    }

    const STRONG_JWT: &str = "qZ7mK2vX9pL4wR8nT1bY6cH3dF5gJ0sA";

    #[test]
    fn weak_secrets_are_rejected_by_default() {
        for jwt in [
            "short",
            "0123456789abcdef",
            // The committed dev literal (55 bytes) and the .env.example placeholder.
            "dev-only-change-me-3f9a1c7e5b2d8460a1f4c9e2b7d6051983ac",
            "change-me-to-a-long-random-string",
        ] {
            let err = check_secrets(jwt, "482916", ExecutionMode::Paper, false).expect_err(jwt);
            assert!(err.to_string().contains("JWT_SECRET"), "{jwt}: {err}");
        }
        for pin in ["000000", "111111", "12345", "123456", "654321", ""] {
            let err = check_secrets(STRONG_JWT, pin, ExecutionMode::Paper, false).expect_err(pin);
            assert!(err.to_string().contains("CONTROL_PIN"), "{pin}: {err}");
        }
    }

    #[test]
    fn strong_secrets_pass_in_both_modes() {
        assert_eq!(check_secrets(STRONG_JWT, "482916", ExecutionMode::Paper, false).expect("ok"), Vec::<String>::new());
        assert!(check_secrets(STRONG_JWT, "482916", ExecutionMode::Live, false).is_ok());
    }

    #[test]
    fn dev_insecure_allows_weak_secrets_in_paper_with_warnings() {
        let warnings = check_secrets("short", "000000", ExecutionMode::Paper, true).expect("allowed");
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn dev_insecure_is_never_allowed_with_live_mode() {
        for (jwt, pin) in [("short", "000000"), (STRONG_JWT, "482916")] {
            let err = check_secrets(jwt, pin, ExecutionMode::Live, true).expect_err("live + dev insecure");
            assert!(err.to_string().contains("MM_DEV_INSECURE"), "{err}");
        }
    }

    #[test]
    fn missing_file_errors() {
        let result = AppConfig::load_from("does/not/exist.yaml");
        assert!(result.is_err());
    }

    // ---- B-01: order caps (R-26), touch margin (R-25), reconcile strikes (R-29) ----

    #[test]
    fn order_path_keys_have_conservative_defaults() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        let caps = cfg.risk.order_caps();
        assert_eq!(caps.max_order_notional_pct, Decimal::new(10, 2));
        assert_eq!(caps.max_open_orders_per_venue, 6);
        assert_eq!(caps.max_open_orders_total, 12);
        assert_eq!(caps.max_orders_per_window, 45);
        assert_eq!(caps.rate_window, std::time::Duration::from_secs(10));
        assert_eq!(cfg.quoting.touch_margin_ticks, 1);
        assert_eq!(cfg.reconciler.mismatch_strikes, 3);
    }

    #[test]
    fn order_path_keys_are_validated() {
        for (from, to, msg) in [
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 0.0\n", "risk.max_drawdown_pct must be in (0.0, 1.0]"),
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 1.5\n", "risk.max_drawdown_pct must be in (0.0, 1.0]"),
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 0.2\n  max_order_notional_pct: \"0\"\n", "risk.max_order_notional_pct must be in (0, 1]"),
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 0.2\n  max_order_notional_pct: \"1.5\"\n", "risk.max_order_notional_pct must be in (0, 1]"),
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 0.2\n  max_order_notional_pct: \"0.04\"\n", "quote_notional_pct must be <= risk.max_order_notional_pct"),
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 0.2\n  max_open_orders_per_venue: 1\n", "risk.max_open_orders_per_venue must be in 2..=1000"),
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 0.2\n  max_open_orders_total: 5\n", "risk.max_open_orders_total must be >= risk.max_open_orders_per_venue"),
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 0.2\n  max_orders_per_window: 0\n", "risk.max_orders_per_window must be in 1..=100000"),
            ("max_drawdown_pct: 0.2\n", "max_drawdown_pct: 0.2\n  order_rate_window_secs: 0\n", "risk.order_rate_window_secs must be in 1..=3600"),
            ("risk_aversion_gamma: 0.1\n", "risk_aversion_gamma: 0.1\n  touch_margin_ticks: 21\n", "quoting.touch_margin_ticks must be in 0..=20"),
            ("interval_secs: 5\n", "interval_secs: 5\n  mismatch_strikes: 0\n", "reconciler.mismatch_strikes must be in 1..=100"),
        ] {
            let err = load_err(&VALID_YAML.replace(from, to));
            assert!(err.contains(msg), "{to}: {err}");
        }
    }

    // ---- S2-T03: fair value / OFI keys ----

    #[test]
    fn fair_value_keys_default_to_mid_and_no_shift() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        assert_eq!(cfg.quoting.fair_value, FairValueMode::Mid);
        assert_eq!(cfg.quoting.ofi_alpha_bps, Decimal::ZERO);
        assert_eq!(cfg.quoting.ofi_clip, Decimal::from(3));
        assert_eq!(cfg.quoting.ofi_max_shift_bps, Decimal::new(5, 1));
    }

    #[test]
    fn fair_value_keys_parse_and_validate() {
        set_env();
        let yaml = VALID_YAML.replace(
            "risk_aversion_gamma: 0.1
",
            "risk_aversion_gamma: 0.1
  fair_value: microprice
  ofi_alpha_bps: \"0.10\"
",
        );
        let file = TempFile::new(&yaml);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        assert_eq!(cfg.quoting.fair_value, FairValueMode::Microprice);
        assert_eq!(cfg.quoting.ofi_alpha_bps, Decimal::new(10, 2));

        for (extra, msg) in [
            ("ofi_alpha_bps: \"1.5\"", "quoting.ofi_alpha_bps must be in 0..=1"),
            ("ofi_alpha_bps: \"-0.1\"", "quoting.ofi_alpha_bps must be in 0..=1"),
            ("ofi_clip: \"0\"", "quoting.ofi_clip must be in (0, 10]"),
            ("ofi_clip: \"11\"", "quoting.ofi_clip must be in (0, 10]"),
            ("ofi_max_shift_bps: \"2.5\"", "quoting.ofi_max_shift_bps must be in 0..=2"),
            ("inventory_age_secs: 90000", "quoting.inventory_age_secs must be in 0..=86400"),
            ("venue_spread_offset_bps: { kraken: \"25\" }", "quoting.venue_spread_offset_bps values must be in 0..=20"),
            ("venue_spread_offset_bps: { coinbase: \"-1\" }", "quoting.venue_spread_offset_bps values must be in 0..=20"),
            ("inventory_age_min_frac: \"0\"", "quoting.inventory_age_min_frac must be in (0, 1]"),
            ("inventory_age_min_frac: \"1.5\"", "quoting.inventory_age_min_frac must be in (0, 1]"),
            ("ofi_max_shift_bps: \"-1\"", "quoting.ofi_max_shift_bps must be in 0..=2"),
            ("basis_halflife_s: 0.1", "quoting.basis_halflife_s must be in 0.5..=3600"),
            ("lead_pull: { pull_move_bps: \"0\" }", "quoting.lead_pull.pull_move_bps must be in 0.1..=50"),
            ("lead_pull: { pull_window_ms: 10 }", "quoting.lead_pull.pull_window_ms must be in 50..=5000"),
            ("lead_pull: { pull_catchup_bps: \"30\" }", "quoting.lead_pull.pull_catchup_bps must be in 0..=20"),
            ("lead_pull: { pull_max_ms: 50 }", "quoting.lead_pull.pull_max_ms must be in 100..=30000"),
        ] {
            let err = load_err(&VALID_YAML.replace("risk_aversion_gamma: 0.1
", &format!("risk_aversion_gamma: 0.1
  {extra}
")));
            assert!(err.contains(msg), "{extra}: {err}");
        }
        let err = load_err(&VALID_YAML.replace("risk_aversion_gamma: 0.1
", "risk_aversion_gamma: 0.1
  fair_value: vwap
"));
        assert!(err.contains("failed to parse config"), "{err}");
    }

    #[test]
    fn fair_value_env_override_parses_and_rejects_garbage() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let mut cfg = AppConfig::load_from(&file.path).expect("load config");
        cfg.apply_fair_value_override(Some("MicroPrice"), Some("0.10")).expect("override");
        assert_eq!(cfg.quoting.fair_value, FairValueMode::Microprice);
        assert_eq!(cfg.quoting.ofi_alpha_bps, Decimal::new(10, 2));
        // empty = keep
        cfg.apply_fair_value_override(Some(""), Some("")).expect("empty override");
        assert_eq!(cfg.quoting.fair_value, FairValueMode::Microprice);
        assert!(cfg.apply_fair_value_override(Some("vwap"), None).is_err());
        assert!(cfg.apply_fair_value_override(None, Some("abc")).is_err());
    }

    #[test]
    fn paper_overrides_switch_profile_fill_model_latency_and_fees() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_string())
        };
        let mut p = cfg.paper.clone();
        p.apply_overrides(&env(&[
            ("MM_PAPER_PROFILE", "optimistic"),
            ("MM_PAPER_FILL_MODEL", "queue"),
            ("MM_PAPER_MD_LATENCY_MS", "40"),
            ("MM_PAPER_MAKER_FEES_BPS", "binance=7.5, Kraken=40"),
        ]))
        .expect("overrides");
        assert_eq!(p.fill_model, FillModel::Queue);
        let (lat, fee) = p.venue_params(Venue::Kraken);
        assert_eq!((lat.placement_ms, lat.market_data_ms), (20, 40));
        assert_eq!(fee.maker_fee_bps, Decimal::from(40));
        assert_eq!(p.venue_params(Venue::Coinbase).1.maker_fee_bps, Decimal::new(40, 2));
        assert_eq!(p.venue_params(Venue::Binance).1.maker_fee_bps, Decimal::new(75, 1));
        for bad in [("MM_PAPER_PROFILE", "fast"), ("MM_PAPER_FILL_MODEL", "fifo"), ("MM_PAPER_MAKER_FEES_BPS", "okx=1")] {
            let mut p = cfg.paper.clone();
            let pairs: &'static [(&'static str, &'static str)] = Box::leak(Box::new([bad]));
            assert!(p.apply_overrides(&env(pairs)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn variant_env_overrides_apply_and_reject_garbage() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let mut cfg = AppConfig::load_from(&file.path).expect("load config");
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_string())
        };
        cfg.apply_variant_overrides(env(&[
            ("MM_RECORDER_ENABLED", "false"),
            ("MM_INVENTORY_AGE_SECS", "300"),
            ("MM_INVENTORY_AGE_MIN_FRAC", "0.4"),
            ("MM_VENUE_SPREAD_OFFSET_BPS", "Kraken=2, coinbase=1"),
            ("MM_EVENT_DRIVEN", "true"),
            ("MM_MIN_REQUOTE_MS", "250"),
            ("MM_LEAD_FAIR_VALUE", "true"),
            ("MM_BASIS_HALFLIFE_S", "12.5"),
            ("MM_LEAD_PULL", "true"),
            ("MM_PULL_MOVE_BPS", "3"),
            ("MM_PULL_WINDOW_MS", "400"),
            ("MM_PULL_CATCHUP_BPS", "0.8"),
            ("MM_PULL_MAX_MS", "1500"),
        ]))
        .expect("overrides");
        assert!(cfg.quoting.lead_fair_value && cfg.quoting.lead_pull.enabled);
        assert!((cfg.quoting.basis_halflife_s - 12.5).abs() < 1e-9);
        assert_eq!(cfg.quoting.lead_pull.pull_move_bps, Decimal::from(3));
        assert_eq!(cfg.quoting.lead_pull.pull_window_ms, 400);
        assert_eq!(cfg.quoting.lead_pull.pull_catchup_bps, Decimal::new(8, 1));
        assert_eq!(cfg.quoting.lead_pull.pull_max_ms, 1500);
        assert!(cfg.validate().is_ok());
        assert!(cfg.apply_variant_overrides(env(&[("MM_LEAD_PULL", "on")])).is_err());
        assert!(cfg.quoting.event_driven);
        assert_eq!(cfg.quoting.min_requote_ms, 250);
        assert!(!cfg.recorder.enabled);
        assert_eq!(cfg.quoting.inventory_age_secs, 300);
        assert_eq!(cfg.quoting.inventory_age_min_frac, Decimal::new(4, 1));
        assert_eq!(cfg.quoting.venue_spread_offset_bps.kraken, Decimal::from(2));
        assert_eq!(cfg.quoting.venue_spread_offset_bps.coinbase, Decimal::ONE);
        assert_eq!(cfg.quoting.venue_spread_offset_bps.binance, Decimal::ZERO);
        // empty / missing = keep
        cfg.apply_variant_overrides(env(&[("MM_INVENTORY_AGE_SECS", " ")])).expect("empty");
        assert_eq!(cfg.quoting.inventory_age_secs, 300);
        assert!(cfg.apply_variant_overrides(env(&[("MM_RECORDER_ENABLED", "maybe")])).is_err());
        assert!(cfg.apply_variant_overrides(env(&[("MM_EVENT_DRIVEN", "yes")])).is_err());
        assert!(cfg.apply_variant_overrides(env(&[("MM_VENUE_SPREAD_OFFSET_BPS", "bitmex=1")])).is_err());
        assert!(cfg.apply_variant_overrides(env(&[("MM_VENUE_SPREAD_OFFSET_BPS", "kraken")])).is_err());
    }

    #[test]
    fn avellaneda_defaults_off_env_switches_it_on_and_ranges_are_checked() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let mut cfg = AppConfig::load_from(&file.path).expect("load config");
        assert_eq!(cfg.quoting.model, QuotingModel::LinearSkew);
        assert!(cfg.quoting.as_settings().is_none());
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_string())
        };
        cfg.apply_variant_overrides(env(&[
            ("MM_QUOTING_MODEL", "as"),
            ("MM_AS_GAMMA", "0.2"),
            ("MM_AS_TAU_S", "30"),
            ("MM_AS_MIN_SPREAD_BPS", "3"),
            ("MM_AS_VOL_HALFLIFE_S", "120"),
            ("MM_BASE_SPREAD_BPS", "14"),
            ("MM_MAX_SKEW_BPS", "15"),
            ("MM_QUOTE_NOTIONAL_PCT", "0.03"),
            ("MM_REQUOTE_THRESHOLD_BPS", "2"),
            ("MM_MAX_QUOTE_LIFE_MS", "10000"),
        ]))
        .expect("overrides");
        assert_eq!(cfg.quoting.base_spread_bps, Decimal::from(14));
        assert_eq!(cfg.quoting.max_skew_bps, Decimal::from(15));
        assert_eq!(cfg.quoting.quote_notional_pct, Decimal::new(3, 2));
        assert_eq!(cfg.quoting.requote_threshold_bps, Decimal::TWO);
        assert_eq!(cfg.quoting.max_quote_life_ms, 10_000);
        assert!(cfg.apply_variant_overrides(env(&[("MM_BASE_SPREAD_BPS", "wide")])).is_err());
        cfg.validate().expect("valid");
        let s = cfg.quoting.as_settings().expect("model as");
        assert!((s.gamma - 0.2).abs() < 1e-12 && (s.tau_s - 30.0).abs() < 1e-12);
        assert!((s.min_spread_bps - 3.0).abs() < 1e-12 && (s.vol_halflife_s - 120.0).abs() < 1e-12);
        assert!((s.k.binance - 0.48).abs() < 1e-12 && (s.max_spread_bps - 40.0).abs() < 1e-12);
        assert!(cfg.apply_variant_overrides(env(&[("MM_QUOTING_MODEL", "gbm")])).is_err());
        cfg.quoting.risk_aversion_gamma = 0.0;
        assert!(cfg.validate().unwrap_err().to_string().contains("risk_aversion_gamma must be in (0, 10]"));
        for (yaml, msg) in [
            ("avellaneda: { tau_s: 0.5 }", "quoting.avellaneda.tau_s must be in 1..=3600"),
            ("avellaneda: { vol_halflife_s: 5000 }", "quoting.avellaneda.vol_halflife_s must be in 1..=3600"),
            ("avellaneda: { k_per_bps: { kraken: 0 } }", "quoting.avellaneda.k_per_bps values must be in (0, 20]"),
            ("avellaneda: { min_spread_bps: 5, max_spread_bps: 4 }", "min_spread_bps <= max_spread_bps"),
        ] {
            let err = load_err(&VALID_YAML.replace("risk_aversion_gamma: 0.1\n", &format!("risk_aversion_gamma: 0.1\n  {yaml}\n")));
            assert!(err.contains(msg), "{yaml}: {err}");
        }
        let f = TempFile::new(&VALID_YAML.replace("risk_aversion_gamma: 0.1\n", "risk_aversion_gamma: 0.1\n  model: as\n"));
        assert_eq!(AppConfig::load_from(&f.path).expect("model as loads").quoting.model, QuotingModel::As);
    }

    #[test]
    fn toxicity_defaults_off_and_yaml_keys_load() {
        set_env();
        let file = TempFile::new(VALID_YAML);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        assert!(!cfg.quoting.toxicity.enabled);
        assert!((cfg.quoting.toxicity.max_factor - 2.0).abs() < 1e-12);

        let yaml = VALID_YAML.replace(
            "risk_aversion_gamma: 0.1
",
            "risk_aversion_gamma: 0.1
  toxicity:
    enabled: true
    max_factor: 3.0
    dir_hold_ms: 1500
",
        );
        let file = TempFile::new(&yaml);
        let cfg = AppConfig::load_from(&file.path).expect("load config");
        assert!(cfg.quoting.toxicity.enabled);
        assert!((cfg.quoting.toxicity.max_factor - 3.0).abs() < 1e-12);
        assert_eq!(cfg.quoting.toxicity.dir_hold_ms, 1500);
        assert_eq!(cfg.quoting.toxicity.vpin_buckets, 20, "unset keys keep defaults");
    }

    #[test]
    fn toxicity_bounds_are_validated_even_when_disabled() {
        for (extra, msg) in [
            ("max_factor: 0.9", "max_factor"),
            ("max_factor: 5.1", "max_factor"),
            ("markout_ewma_alpha: 0", "markout_ewma_alpha"),
            ("markout_ewma_alpha: 1.5", "markout_ewma_alpha"),
            ("markout_decay_secs: 0.5", "markout_decay_secs"),
            ("markout_ref_bps: 0", "markout_ref_bps"),
            ("vpin_bucket_usd: 10", "vpin_bucket_usd"),
            ("vpin_buckets: 1", "vpin_buckets"),
            ("vpin_low: 0.9", "vpin_low/vpin_high"),
            ("vpin_high: 1.1", "vpin_low/vpin_high"),
            ("dir_ofi_threshold: 0", "dir_ofi_threshold"),
            ("dir_momentum_threshold: 1.5", "dir_momentum_threshold"),
            ("dir_widen_mult: 0.5", "dir_widen_mult"),
            ("dir_widen_mult: 3.5", "dir_widen_mult"),
            ("dir_hold_ms: 60001", "dir_hold_ms"),
        ] {
            let yaml = VALID_YAML.replace(
                "risk_aversion_gamma: 0.1
",
                &format!("risk_aversion_gamma: 0.1
  toxicity:
    {extra}
"),
            );
            let err = load_err(&yaml);
            assert!(err.contains(&format!("quoting.toxicity.{msg}")), "{extra}: {err}");
        }
    }

    #[test]
    fn toxicity_env_switch_parses_booleans_and_rejects_garbage() {
        assert!(ToxicityConfig::parse_enabled("true").unwrap());
        assert!(ToxicityConfig::parse_enabled(" TRUE ").unwrap());
        assert!(ToxicityConfig::parse_enabled("1").unwrap());
        assert!(!ToxicityConfig::parse_enabled("false").unwrap());
        assert!(!ToxicityConfig::parse_enabled("0").unwrap());
        assert!(ToxicityConfig::parse_enabled("yes").is_err());
    }
}
