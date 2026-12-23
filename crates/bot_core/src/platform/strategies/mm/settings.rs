//! Parameters of `mm` and the engine settings built from them.
//!
//! One table row per key of `config/config.yaml` (`market_data`, `signals`,
//! `regime`, `quoting`): same key, same default, same range as
//! `AppConfig::validate`. Money limits are not parameters: they come from the
//! deposit and the `limits` of the instance, so a deposit scenario scales them.

use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Number, Value};
use shared_core::math::to_f64;

use crate::config::{QuotingConfig, RegimeConfig, RiskConfig, SignalsConfig};
use crate::platform::runtime::{FieldError, InstanceCfg, ParamKind, ParamSpec, Params};
use crate::quoting::event_requote::EVENT_RESERVE_ORDERS;
use crate::supervisor::QuotingInputs;

/// Type and inclusive range of a row.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Int(i64, i64),
    /// Exact decimal in the engine.
    Dec(&'static str, &'static str),
    /// `f64` in the engine; written as a decimal like every fraction.
    Float(&'static str, &'static str),
    Bool,
    Text(&'static [&'static str]),
}

use Kind::{Bool, Dec, Float, Int, Text};

/// `(name, section, key in the section, kind, default, description)`. The name
/// is the key with `_` for `.`.
type Row = (&'static str, &'static str, &'static str, Kind, &'static str, &'static str);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    ("stale_threshold_ms", "market_data", "stale_threshold_ms", Int(50, 60_000), "500", "A venue book older than this is not quoted, ms."),
    ("max_venue_divergence_bps", "market_data", "max_venue_divergence_bps", Dec("0", "10000"), "25", "A venue mid further than this from every other fresh venue is not quoted, bps; 0 = off."),

    ("cum_delta_window_secs", "signals", "cum_delta_window_secs", Int(1, 86_400), "60", "Cumulative delta window, s."),
    ("ofi_levels", "signals", "ofi_levels", Int(1, 100), "5", "Book levels of the order-flow imbalance."),
    ("momentum_window_trades", "signals", "momentum_window_trades", Int(1, 100_000), "100", "Trade momentum window, prints."),
    ("vol_window_size", "signals", "vol_window_size", Int(2, 100_000), "120", "Realized volatility window, samples."),
    ("vol_sample_interval_secs", "signals", "vol_sample_interval_secs", Float("0.001", "3600"), "1.0", "Assumed sample interval of the volatility, s."),
    ("vol_sampling", "signals", "vol_sampling", Text(&["update", "time"]), "update", "Volatility sample: update = every book of any venue; time = one mid per interval, per venue."),
    ("large_print_threshold_eth", "signals", "large_print_threshold_eth", Dec("0", "1000000000"), "10", "Large print size, base units."),
    ("large_print_tail_window_secs", "signals", "large_print_tail_window_secs", Int(1, 86_400), "60", "Window of a large-print cluster, s."),
    ("large_print_tail_threshold", "signals", "large_print_tail_threshold", Int(1, 10_000), "3", "Large prints that make a cluster."),

    ("chaotic_vol_threshold", "regime", "chaotic_vol_threshold", Float("0", "1000"), "0.80", "Annualized volatility above which the regime is chaotic."),
    ("trending_momentum_threshold", "regime", "trending_momentum_threshold", Float("0", "1"), "0.70", "|Momentum| above which the regime is trending."),
    ("min_confidence", "regime", "min_confidence", Float("0", "1"), "0.5", "Lowest reported confidence."),
    ("max_confidence", "regime", "max_confidence", Float("0", "1"), "1.0", "Highest reported confidence."),
    ("confirm_ticks", "regime", "confirm_ticks", Int(0, 3_600), "5", "Seconds a new regime must hold; chaotic applies at once."),
    ("multipliers_ranging_spread_mult", "regime", "multipliers.ranging.spread_mult", Float("0.1", "20"), "1.0", "Spread multiplier, ranging."),
    ("multipliers_ranging_size_mult", "regime", "multipliers.ranging.size_mult", Float("0", "10"), "1.0", "Size multiplier, ranging."),
    ("multipliers_trending_spread_mult", "regime", "multipliers.trending.spread_mult", Float("0.1", "20"), "1.5", "Spread multiplier, trending."),
    ("multipliers_trending_size_mult", "regime", "multipliers.trending.size_mult", Float("0", "10"), "0.7", "Size multiplier, trending."),
    ("multipliers_chaotic_spread_mult", "regime", "multipliers.chaotic.spread_mult", Float("0.1", "20"), "2.5", "Spread multiplier, chaotic."),
    ("multipliers_chaotic_size_mult", "regime", "multipliers.chaotic.size_mult", Float("0", "10"), "0.4", "Size multiplier, chaotic."),

    ("cycle_interval_ms", "quoting", "cycle_interval_ms", Int(50, 60_000), "500", "Quoting cycle, ms."),
    ("base_spread_bps", "quoting", "base_spread_bps", Dec("0", "1000"), "10", "Full spread before the regime multiplier, bps."),
    ("max_skew_bps", "quoting", "max_skew_bps", Dec("0", "1000"), "25", "Skew at the full position, bps."),
    ("quote_notional_pct", "quoting", "quote_notional_pct", Dec("0.0001", "1"), "0.05", "Quote size, fraction of the deposit."),
    ("risk_aversion_gamma", "quoting", "risk_aversion_gamma", Float("0.000001", "10"), "0.1", "Risk aversion per bps (model as)."),
    ("requote_threshold_bps", "quoting", "requote_threshold_bps", Dec("0", "1000"), "1", "A side follows the market once it is this far behind, bps."),
    ("max_quote_life_ms", "quoting", "max_quote_life_ms", Int(100, 86_400_000), "30000", "Quotes older than this are replaced, ms."),
    ("touch_margin_ticks", "quoting", "touch_margin_ticks", Int(0, 20), "1", "Distance kept from the opposite touch, ticks."),
    ("fair_value", "quoting", "fair_value", Text(&["mid", "microprice"]), "mid", "Price the quotes are centred on."),
    ("ofi_alpha_bps", "quoting", "ofi_alpha_bps", Dec("0", "1"), "0", "Fair-value shift per unit of order-flow imbalance, bps; 0 = off."),
    ("ofi_clip", "quoting", "ofi_clip", Dec("0.0001", "10"), "3", "Clip of the normalised imbalance."),
    ("ofi_max_shift_bps", "quoting", "ofi_max_shift_bps", Dec("0", "2"), "0.5", "Cap of the imbalance shift, bps."),
    ("inventory_age_secs", "quoting", "inventory_age_secs", Int(0, 86_400), "0", "Age after which the reducing side joins the touch, s; 0 = off."),
    ("inventory_age_min_frac", "quoting", "inventory_age_min_frac", Dec("0.0001", "1"), "0.5", "Share of the max position above which the age counts."),
    ("venue_spread_offset_bps_binance", "quoting", "venue_spread_offset_bps.binance", Dec("0", "20"), "0", "Extra distance per side on Binance, bps."),
    ("venue_spread_offset_bps_coinbase", "quoting", "venue_spread_offset_bps.coinbase", Dec("0", "20"), "0", "Extra distance per side on Coinbase, bps."),
    ("venue_spread_offset_bps_kraken", "quoting", "venue_spread_offset_bps.kraken", Dec("0", "20"), "0", "Extra distance per side on Kraken, bps."),
    ("event_driven", "quoting", "event_driven", Bool, "false", "Requote a venue on its book update, not only on the cycle."),
    ("min_requote_ms", "quoting", "min_requote_ms", Int(10, 10_000), "100", "Min time between two event requotes of a venue, ms."),
    ("lead_fair_value", "quoting", "lead_fair_value", Bool, "false", "Quote Coinbase and Kraken around Binance + basis."),
    ("basis_halflife_s", "quoting", "basis_halflife_s", Float("0.5", "3600"), "30", "Half-life of the basis, s."),
    ("lead_pull_enabled", "quoting", "lead_pull.enabled", Bool, "false", "Pull the side a Binance move runs into."),
    ("lead_pull_pull_move_bps", "quoting", "lead_pull.pull_move_bps", Dec("0.1", "50"), "2", "Binance move that pulls, bps."),
    ("lead_pull_pull_window_ms", "quoting", "lead_pull.pull_window_ms", Int(50, 5_000), "500", "Window of that move, ms."),
    ("lead_pull_pull_catchup_bps", "quoting", "lead_pull.pull_catchup_bps", Dec("0", "20"), "0.5", "Distance to Binance that ends a pull, bps."),
    ("lead_pull_pull_max_ms", "quoting", "lead_pull.pull_max_ms", Int(100, 30_000), "2000", "Longest pull, ms."),
    ("model", "quoting", "model", Text(&["linear_skew", "as"]), "linear_skew", "Spread and skew model; as = Avellaneda-Stoikov."),
    ("avellaneda_tau_s", "quoting", "avellaneda.tau_s", Float("1", "3600"), "60", "Horizon, s (model as)."),
    ("avellaneda_vol_halflife_s", "quoting", "avellaneda.vol_halflife_s", Float("1", "3600"), "60", "Half-life of the mid variance, s (model as)."),
    ("avellaneda_k_per_bps_binance", "quoting", "avellaneda.k_per_bps.binance", Float("0.0001", "20"), "0.48", "Fill-intensity decay on Binance, 1/bps (model as)."),
    ("avellaneda_k_per_bps_coinbase", "quoting", "avellaneda.k_per_bps.coinbase", Float("0.0001", "20"), "0.25", "Fill-intensity decay on Coinbase, 1/bps (model as)."),
    ("avellaneda_k_per_bps_kraken", "quoting", "avellaneda.k_per_bps.kraken", Float("0.0001", "20"), "0.35", "Fill-intensity decay on Kraken, 1/bps (model as)."),
    ("avellaneda_min_spread_bps", "quoting", "avellaneda.min_spread_bps", Float("0", "200"), "2", "Lowest full spread, bps (model as)."),
    ("avellaneda_max_spread_bps", "quoting", "avellaneda.max_spread_bps", Float("0", "200"), "40", "Highest full spread, bps (model as)."),
    ("toxicity_enabled", "quoting", "toxicity.enabled", Bool, "false", "Widen on toxic flow."),
    ("toxicity_max_factor", "quoting", "toxicity.max_factor", Float("1", "5"), "1.5", "Highest widening of both sides."),
    ("toxicity_markout_ewma_alpha", "quoting", "toxicity.markout_ewma_alpha", Float("0.0001", "1"), "0.2", "Weight of a new 5 s markout."),
    ("toxicity_markout_decay_secs", "quoting", "toxicity.markout_decay_secs", Float("1", "3600"), "60", "Half-life of the markout without fills, s."),
    ("toxicity_markout_ref_bps", "quoting", "toxicity.markout_ref_bps", Float("0.1", "100"), "4.0", "Adverse markout that counts in full, bps."),
    ("toxicity_vpin_bucket_usd", "quoting", "toxicity.vpin_bucket_usd", Float("100", "100000000"), "50000", "VPIN bucket, USD."),
    ("toxicity_vpin_buckets", "quoting", "toxicity.vpin_buckets", Int(2, 500), "20", "VPIN buckets averaged."),
    ("toxicity_vpin_low", "quoting", "toxicity.vpin_low", Float("0", "1"), "0.4", "VPIN that counts as 0."),
    ("toxicity_vpin_high", "quoting", "toxicity.vpin_high", Float("0", "1"), "0.8", "VPIN that counts in full."),
    ("toxicity_dir_ofi_threshold", "quoting", "toxicity.dir_ofi_threshold", Float("0.0001", "10"), "1.0", "|Imbalance| of a directional trigger."),
    ("toxicity_dir_momentum_threshold", "quoting", "toxicity.dir_momentum_threshold", Float("0.0001", "1"), "0.5", "|Momentum| of a directional trigger."),
    ("toxicity_dir_widen_mult", "quoting", "toxicity.dir_widen_mult", Float("1", "3"), "1.25", "Extra widening of the hit side."),
    ("toxicity_dir_hold_ms", "quoting", "toxicity.dir_hold_ms", Int(0, 60_000), "3000", "How long the hit side stays wide, ms."),
    // Not in config.yaml: where the regime comes from.
    ("regime_source", "", "", Text(&["computed", "recorded"]), "computed", "computed = classify live data; recorded = the regimes stored with md_* data (replay only)."),
    // Not in config.yaml: the `bot` has no cap per venue.
    ("venue_room", "", "", Bool, "true", "Cut a quote to the room the risk gate leaves on its venue; false = ask for the full size, the gate still refuses what is above a cap (parity check only)."),
    // Not in config.yaml: the fast path (F3-31).
    ("touch", "", "", Bool, "false", "Subscribe the touch (BBO; Binance bookTicker with the fast feed) and requote a venue on it; needs event_driven."),
    ("pace_from_budget", "", "", Bool, "false", "Raise min_requote_ms to the order budget (window / ((orders per venue and window - 4) / 2)) and pace the cycle by it too."),
    ("cancel_replace", "", "", Bool, "false", "Replace a resting quote with one cancel-replace request instead of a cancel and a new order."),
];

/// Parameters that are not keys of `config.yaml`.
#[cfg(test)]
const PLUGIN_ONLY: usize = 5;

/// Everything the plugin builds its engine from.
#[derive(Debug, Clone)]
pub struct Settings {
    pub quoting: QuotingConfig,
    pub signals: SignalsConfig,
    pub regime: RegimeConfig,
    pub risk: RiskConfig,
    pub stale_threshold_ms: u64,
    pub max_venue_divergence_bps: Decimal,
    /// Regimes arrive as events instead of being computed.
    pub recorded_regime: bool,
    /// Quotes are cut to what the risk gate would let through. Not a safety
    /// switch: the gate checks every order either way.
    pub venue_room: bool,
    /// The fast path (F3-31).
    pub fast: FastPath,
}

/// Parameters of the fast path (F3-31); all off in `mm-*`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FastPath {
    /// Requote on the touch.
    pub touch: bool,
    /// `min_requote_ms` was raised to the pace of the order budget, and the
    /// cycle keeps it too.
    pub pace_from_budget: bool,
    /// Requotes are cancel-replace requests.
    pub cancel_replace: bool,
}

/// Milliseconds between two two-sided requotes of one venue that spend its
/// budget evenly over the window: `window / ((orders per window - the cycle's
/// reserve) / 2)`, rounded up. The event path then never runs into the reserve
/// it leaves to the cycle, so it is never shut out for the rest of a window.
#[must_use]
pub fn budget_pace_ms(risk: &RiskConfig) -> u64 {
    let window_ms = risk.order_rate_window_secs.saturating_mul(1_000);
    let event_orders = risk.max_orders_per_window.saturating_sub(EVENT_RESERVE_ORDERS);
    let requotes = u64::try_from((event_orders / 2).max(1)).unwrap_or(u64::MAX);
    window_ms.div_ceil(requotes)
}

/// Parameter list of the plug-in.
pub fn specs() -> Vec<ParamSpec> {
    let dec = |text: &str| text.parse::<Decimal>().expect("range of the table is a decimal");
    ROWS.iter()
        .map(|&(name, _, _, kind, default, description)| {
            let (kind, default) = match kind {
                Int(min, max) => (ParamKind::Int { min, max }, json!(default.parse::<i64>().expect("default of the table is an integer"))),
                Dec(min, max) | Float(min, max) => (ParamKind::Decimal { min: dec(min), max: dec(max) }, json!(default)),
                Bool => (ParamKind::Bool, json!(default == "true")),
                Text(choices) => (ParamKind::Text { choices }, json!(default)),
            };
            ParamSpec { name, kind, default: Some(default), description }
        })
        .collect()
}

fn value(name: &str, kind: Kind, params: &Params) -> Result<Value, FieldError> {
    Ok(match kind {
        Int(..) => json!(params.int(name)?),
        Dec(..) => json!(params.decimal(name)?.to_string()),
        Float(..) => {
            let number = params.decimal(name)?.to_string().parse().ok().and_then(Number::from_f64);
            Value::Number(number.ok_or_else(|| FieldError::new(format!("params.{name}"), "not a number"))?)
        }
        Bool => json!(params.bool(name)?),
        Text(_) => json!(params.text(name)?),
    })
}

/// Sets `key` (`a.b.c`) in nested objects.
fn insert(map: &mut Map<String, Value>, key: &str, v: Value) {
    if let Some((head, rest)) = key.split_once('.') {
        if let Value::Object(inner) = map.entry(head).or_insert_with(|| json!({})) {
            insert(inner, rest, v);
        }
    } else {
        map.insert(key.to_owned(), v);
    }
}

/// One section of `config.yaml`, read the way the `bot` reads it.
fn section<T: DeserializeOwned>(name: &str, params: &Params) -> Result<T, FieldError> {
    let mut map = Map::new();
    for &(param, of, key, kind, ..) in ROWS.iter().filter(|r| r.1 == name) {
        debug_assert_eq!(of, name);
        insert(&mut map, key, value(param, kind, params)?);
    }
    serde_json::from_value(Value::Object(map)).map_err(|e| FieldError::new(format!("params ({name})"), e.to_string()))
}

/// The limits of the instance in the terms of the engine: fractions of the
/// deposit, and the order window of one venue.
fn risk(cfg: &InstanceCfg) -> RiskConfig {
    let l = &cfg.limits;
    let (orders, secs) = l.order_window.map_or((l.max_orders_per_sec, 1), |w| (w.max_orders, w.secs));
    RiskConfig {
        capital_usd: cfg.deposit,
        max_position_pct: l.max_position_usd / cfg.deposit,
        daily_loss_pct: l.daily_loss_pct,
        max_drawdown_pct: to_f64(l.max_drawdown_pct),
        price_collar_bps: l.collar_bps,
        // Not read by the engine; the runtime has its own check of dead feeds.
        all_venues_down_kill_secs: 30,
        max_order_notional_pct: l.max_order_usd / cfg.deposit,
        max_open_orders_per_venue: l.max_venue_orders.unwrap_or(l.max_open_orders),
        max_open_orders_total: l.max_open_orders,
        max_orders_per_window: (orders / cfg.instruments.len().max(1)).max(1),
        order_rate_window_secs: secs.into(),
    }
}

impl Settings {
    /// Engine settings of one instance.
    ///
    /// # Errors
    /// The parameter that contradicts another one or a limit.
    pub fn new(cfg: &InstanceCfg, params: &Params) -> Result<Self, FieldError> {
        let mut quoting: QuotingConfig = section("quoting", params)?;
        let regime: RegimeConfig = section("regime", params)?;
        let fail = |name: &str, message: &str| Err(FieldError::new(format!("params.{name}"), message));
        quoting.toxicity.validate().map_err(|e| FieldError::new("params.toxicity", e.to_string()))?;
        if quoting.avellaneda.min_spread_bps > quoting.avellaneda.max_spread_bps {
            return fail("avellaneda_min_spread_bps", "must not be above avellaneda_max_spread_bps");
        }
        if regime.min_confidence > regime.max_confidence {
            return fail("min_confidence", "must not be above max_confidence");
        }
        let quote = quoting.quote_notional_usd(cfg.deposit);
        if quote > cfg.limits.max_order_usd || quote > cfg.limits.max_position_usd {
            return fail("quote_notional_pct", "one quote is above limits.max_order_usd or limits.max_position_usd");
        }
        let touch = params.bool("touch")?;
        if touch && !quoting.event_driven {
            return fail("touch", "needs event_driven: true");
        }
        let risk = risk(cfg);
        let pace_from_budget = params.bool("pace_from_budget")?;
        if pace_from_budget {
            quoting.min_requote_ms = quoting.min_requote_ms.max(budget_pace_ms(&risk));
        }
        Ok(Self {
            quoting,
            signals: section("signals", params)?,
            regime,
            risk,
            stale_threshold_ms: params.int("stale_threshold_ms")?.unsigned_abs(),
            max_venue_divergence_bps: params.decimal("max_venue_divergence_bps")?,
            recorded_regime: params.text("regime_source")? == "recorded",
            venue_room: params.bool("venue_room")?,
            fast: FastPath { touch, pace_from_budget, cancel_replace: params.bool("cancel_replace")? },
        })
    }

    pub const fn inputs(&self) -> QuotingInputs<'_> {
        QuotingInputs {
            quoting: &self.quoting,
            signals: &self.signals,
            risk: &self.risk,
            stale_threshold_ms: self.stale_threshold_ms,
            max_venue_divergence_bps: self.max_venue_divergence_bps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MarketDataConfig;
    use std::path::Path;

    const CONFIG: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/config.yaml");
    /// Keys of the four sections the engine does not use.
    const IGNORED: [&str; 7] = [
        "market_data.orderbook_depth",
        "market_data.tape_window_secs",
        "market_data.reconnect.initial_backoff_secs",
        "market_data.reconnect.max_backoff_secs",
        "market_data.reconnect.degraded_after_attempts",
        "market_data.reconnect.down_after_attempts",
        "regime.model_path",
    ];

    fn instance(limits: &str) -> InstanceCfg {
        InstanceCfg::from_yaml(&format!(
            "id: mm-t\nstrategy: mm\ninstruments: [\"binance_spot:ETHUSDT:spot\", \"kraken_spot:ETH/USDT:spot\"]\n\
             fee_tier: {{ binance_spot: retail, kraken_spot: retail }}\n\
             latency: {{ binance_spot: {{ order_ms: 1, cancel_ms: 1 }}, kraken_spot: {{ order_ms: 1, cancel_ms: 1 }} }}\n{limits}"
        ))
        .unwrap()
    }

    fn file() -> config::Config {
        config::Config::builder().add_source(config::File::from(Path::new(CONFIG))).build().unwrap()
    }

    fn leaves(prefix: &str, v: &Value, out: &mut Vec<(String, Value)>) {
        if let Value::Object(map) = v {
            for (k, v) in map {
                leaves(&format!("{prefix}.{k}"), v, out);
            }
        } else {
            out.push((prefix.to_owned(), v.clone()));
        }
    }

    /// `section.key` -> value of every key of the four sections.
    fn config_keys() -> Vec<(String, Value)> {
        let yaml: Value = file().try_deserialize().unwrap();
        let mut out = Vec::new();
        for section in ["market_data", "signals", "regime", "quoting"] {
            leaves(section, &yaml[section], &mut out);
        }
        out
    }

    fn settings(cfg: &InstanceCfg, raw: &Map<String, Value>) -> Result<Settings, FieldError> {
        Settings::new(cfg, &Params::validate(&specs(), raw)?)
    }

    #[test]
    fn should_have_a_parameter_for_every_key_of_the_engine_config() {
        let missing: Vec<_> = config_keys()
            .into_iter()
            .map(|(key, _)| key)
            .filter(|key| !IGNORED.contains(&key.as_str()) && !ROWS.iter().any(|r| *key == format!("{}.{}", r.1, r.2)))
            .collect();
        assert!(missing.is_empty(), "config.yaml keys without a parameter: {missing:?}");
        for (name, section, key, ..) in ROWS.iter().filter(|r| !r.1.is_empty()) {
            assert_eq!(*name, key.replace('.', "_"), "{section}");
        }
    }

    /// The check of the plan: parameters built from config.yaml, and the
    /// defaults, give the settings the live engine runs on.
    #[test]
    fn should_equal_the_live_engine_settings() {
        // As `AppConfig` reads them, without the secrets it wants from the environment.
        let live = file();
        let md: MarketDataConfig = live.get("market_data").unwrap();
        let raw: Map<String, Value> = config_keys()
            .into_iter()
            .filter_map(|(key, v)| ROWS.iter().find(|r| key == format!("{}.{}", r.1, r.2)).map(|r| (r.0.to_owned(), v)))
            .collect();
        assert_eq!(raw.len(), ROWS.len() - PLUGIN_ONLY, "all but regime_source, venue_room and the fast path");
        for raw in [raw, Map::new()] {
            let s = settings(&instance(""), &raw).unwrap();
            assert_eq!(format!("{:?}", s.quoting), format!("{:?}", live.get::<QuotingConfig>("quoting").unwrap()));
            assert_eq!(format!("{:?}", s.signals), format!("{:?}", live.get::<SignalsConfig>("signals").unwrap()));
            assert_eq!(format!("{:?}", s.regime), format!("{:?}", live.get::<RegimeConfig>("regime").unwrap()));
            assert_eq!(s.stale_threshold_ms, md.stale_threshold_ms);
            assert_eq!(s.max_venue_divergence_bps, md.max_venue_divergence_bps);
            assert!(!s.recorded_regime);
        }
    }

    #[test]
    fn should_take_the_money_limits_from_the_instance() {
        let limits = "deposit: \"20000\"\nlimits: { max_position_usd: 5000, max_order_usd: 1000, max_open_orders: 12, \
                      max_venue_orders: 6, order_window: { max_orders: 90, secs: 10 }, collar_bps: 50 }\n";
        let r = settings(&instance(limits), &Map::new()).unwrap().risk;
        assert_eq!((r.capital_usd, r.max_position_pct), (Decimal::from(20_000), Decimal::new(25, 2)));
        assert_eq!((r.max_orders_per_window, r.order_rate_window_secs), (45, 10), "the window is shared by two venues");
        assert_eq!((r.max_open_orders_per_venue, r.price_collar_bps), (6, Decimal::from(50)));
    }

    /// Only `mm_parity` compares without the cut (F3-34).
    #[test]
    fn should_keep_the_venue_room_on_in_both_configured_instances() {
        let on = |raw: &Map<String, Value>| Params::validate(&specs(), raw).unwrap().bool("venue_room").unwrap();
        assert!(on(&Map::new()), "the default");
        for (name, yaml) in [
            ("mm-eth", include_str!("../../../../../../config/strategies/mm-eth.yaml")),
            ("mm-btc", include_str!("../../../../../../config/strategies/mm-btc.yaml")),
        ] {
            let cfg = InstanceCfg::from_yaml(yaml).unwrap();
            assert_eq!(cfg.id, name);
            assert!(!cfg.params.contains_key("venue_room"), "{name} sets it");
        }
    }

    #[test]
    fn should_name_the_contradicting_parameter() {
        let one = |k: &str, v: Value| Map::from_iter([(k.to_owned(), v)]);
        for (raw, field) in [
            (one("avellaneda_min_spread_bps", json!(50)), "params.avellaneda_min_spread_bps"),
            (one("toxicity_vpin_low", json!("0.9")), "params.toxicity"),
            (one("min_confidence", json!(1)), ""),
            (one("quote_notional_pct", json!("0.2")), "params.quote_notional_pct"),
            (one("touch_margin_ticks", json!(21)), "params.touch_margin_ticks"),
        ] {
            let got = settings(&instance(""), &raw).err().map_or(String::new(), |e| e.field);
            assert_eq!(got, field);
        }
    }
}
