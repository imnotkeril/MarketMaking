//! Config of one strategy instance (`config/strategies/<id>.yaml`).

use std::collections::{BTreeMap, BTreeSet};

use config::{Config, File, FileFormat};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use shared_core::market::{InstrumentId, VenueId};

use super::params::FieldError;
use crate::platform::account::OrderWindow;
use crate::platform::exec::{ImpactModel, QueueModel};

/// Simulated latency towards one venue, milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatencyCfg {
    /// Decision -> order live at the venue.
    pub order_ms: u32,
    /// Cancel request -> order gone.
    pub cancel_ms: u32,
    /// Venue event -> strategy sees it (added on top of the real feed delay).
    #[serde(default)]
    pub market_data_ms: u32,
}

/// Risk limits of one instance. Defaults are deliberately small.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsCfg {
    /// Per instrument, resting orders included, quote units.
    pub max_position_usd: Decimal,
    pub max_order_usd: Decimal,
    pub max_open_orders: usize,
    /// Open orders on one venue; not set = only `max_open_orders` counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_venue_orders: Option<usize>,
    pub max_orders_per_sec: usize,
    /// A second, longer order-rate limit over the whole instance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order_window: Option<OrderWindow>,
    /// Furthest a limit price may be from the reference, bps.
    pub collar_bps: Decimal,
    /// Fraction of day-start equity; locks until the next UTC midnight.
    pub daily_loss_pct: Decimal,
    /// Fraction of peak equity; kills until cleared.
    pub max_drawdown_pct: Decimal,
}

impl Default for LimitsCfg {
    fn default() -> Self {
        Self {
            max_position_usd: Decimal::from(5_000),
            max_order_usd: Decimal::from(1_000),
            max_open_orders: 50,
            max_venue_orders: None,
            max_orders_per_sec: 10,
            order_window: None,
            collar_bps: Decimal::from(100),
            daily_loss_pct: Decimal::new(3, 2),
            max_drawdown_pct: Decimal::new(20, 2),
        }
    }
}

/// What happens to the position when the instance is killed or panics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KillPolicy {
    /// Close at market (paper).
    #[default]
    Flatten,
    Hold,
}

fn default_deposit() -> Decimal {
    Decimal::from(10_000)
}

const fn default_stale_ms() -> u32 {
    5_000
}

/// One configured instance. Parameters are validated against the strategy's
/// own specs by `strategies::registry::build`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceCfg {
    /// `[a-z0-9-]`, 1..=32 chars; part of every client order id.
    pub id: String,
    /// Registry name.
    pub strategy: String,
    #[serde(default)]
    pub params: Map<String, Value>,
    /// Text form `venue:SYMBOL:kind`.
    #[serde(with = "instrument_list")]
    pub instruments: Vec<InstrumentId>,
    #[serde(default = "default_deposit")]
    pub deposit: Decimal,
    /// Tier id from `config/fees/<venue>.yaml`, one entry per venue used.
    pub fee_tier: BTreeMap<VenueId, String>,
    /// One entry per venue used.
    pub latency: BTreeMap<VenueId, LatencyCfg>,
    #[serde(default)]
    pub limits: LimitsCfg,
    #[serde(default)]
    pub on_kill: KillPolicy,
    /// A book older than this makes the instrument stale.
    #[serde(default = "default_stale_ms")]
    pub stale_ms: u32,
    /// History replayed with orders muted before trading starts.
    #[serde(default)]
    pub warmup_mins: u32,
    /// Paper queue model (MM-Q1). Left out of the stored config when it is the
    /// default, so configs and their hashes from before MM-Q1 stay the same.
    #[serde(default, skip_serializing_if = "is_default_queue")]
    pub paper_queue: QueueModel,
    /// Paper own-impact model per venue (BIG-03). Empty = none, and left out of
    /// the stored config, so older configs and their hashes stay the same.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paper_impact: BTreeMap<VenueId, ImpactModel>,
    /// Paper cross fills (SIM-01, `PaperExecution::with_cross_fill`). Off and
    /// left out of the stored config by default, so older hashes stay the same.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paper_cross_fill: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` passes a reference
fn is_default_queue(q: &QueueModel) -> bool {
    *q == QueueModel::default()
}

mod instrument_list {
    use super::{Deserialize, Deserializer, InstrumentId, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &[InstrumentId], s: S) -> Result<S::Ok, S::Error> {
        v.iter().map(ToString::to_string).collect::<Vec<_>>().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<InstrumentId>, D::Error> {
        Vec::<String>::deserialize(d)?.iter().map(|s| s.parse().map_err(serde::de::Error::custom)).collect()
    }
}

impl InstanceCfg {
    /// Parses and validates one YAML document.
    ///
    /// # Errors
    /// Names the offending field when the file is well formed but wrong.
    pub fn from_yaml(text: &str) -> Result<Self, FieldError> {
        let cfg: Self = Config::builder()
            .add_source(File::from_str(text, FileFormat::Yaml))
            .build()
            .and_then(Config::try_deserialize)
            .map_err(|e| FieldError::new("instance", e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Checks everything that does not need the strategy or the venue.
    ///
    /// # Errors
    /// The first invalid field.
    pub fn validate(&self) -> Result<(), FieldError> {
        let fail = |field: &str, message: &str| Err(FieldError::new(field, message));
        let id_ok = (1..=32).contains(&self.id.len())
            && self.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !id_ok {
            return fail("id", "want 1..=32 chars of [a-z0-9-]");
        }
        if self.instruments.is_empty() {
            return fail("instruments", "at least one is required");
        }
        if self.instruments.iter().collect::<BTreeSet<_>>().len() != self.instruments.len() {
            return fail("instruments", "duplicate instrument");
        }
        if self.deposit <= Decimal::ZERO {
            return fail("deposit", "must be positive");
        }
        let venues: BTreeSet<&VenueId> = self.instruments.iter().map(|i| &i.venue).collect();
        same_venues("fee_tier", &venues, &self.fee_tier.keys().collect())?;
        same_venues("latency", &venues, &self.latency.keys().collect())?;
        if self.stale_ms == 0 {
            return fail("stale_ms", "must be positive");
        }
        self.limits.validate()
    }
}

/// A missing venue would silently trade free or instantly, an extra one is a typo.
fn same_venues(field: &str, used: &BTreeSet<&VenueId>, given: &BTreeSet<&VenueId>) -> Result<(), FieldError> {
    if let Some(v) = used.difference(given).next() {
        return Err(FieldError::new(format!("{field}.{v}"), "missing for a venue in `instruments`"));
    }
    if let Some(v) = given.difference(used).next() {
        return Err(FieldError::new(format!("{field}.{v}"), "no instrument uses this venue"));
    }
    Ok(())
}

impl LimitsCfg {
    fn validate(&self) -> Result<(), FieldError> {
        let fail = |name: &str, message: &str| Err(FieldError::new(format!("limits.{name}"), message));
        let window = self.order_window.unwrap_or(OrderWindow { max_orders: 1, secs: 1 });
        for (name, v) in [
            ("max_position_usd", self.max_position_usd),
            ("max_order_usd", self.max_order_usd),
            ("max_open_orders", self.max_open_orders.into()),
            ("max_venue_orders", self.max_venue_orders.unwrap_or(1).into()),
            ("max_orders_per_sec", self.max_orders_per_sec.into()),
            ("order_window.max_orders", window.max_orders.into()),
            ("order_window.secs", window.secs.into()),
            ("collar_bps", self.collar_bps),
            ("daily_loss_pct", self.daily_loss_pct),
            ("max_drawdown_pct", self.max_drawdown_pct),
        ] {
            if v <= Decimal::ZERO {
                return fail(name, "must be positive");
            }
        }
        for (name, v) in [("daily_loss_pct", self.daily_loss_pct), ("max_drawdown_pct", self.max_drawdown_pct)] {
            if v >= Decimal::ONE {
                return fail(name, "is a fraction, want below 1");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    const GOOD: &str = r#"
id: grid-sol
strategy: grid
params: { levels: 10, spacing_bps: "12.5" }
instruments: ["binance_usdm:SOLUSDT:perp"]
fee_tier: { binance_usdm: retail }
latency: { binance_usdm: { order_ms: 50, cancel_ms: 50 } }
limits: { max_order_usd: "500" }
"#;

    #[test]
    fn should_load_a_minimal_file_with_safe_defaults() {
        let c = InstanceCfg::from_yaml(GOOD).unwrap();
        assert_eq!(c.instruments[0].to_string(), "binance_usdm:SOLUSDT:perp");
        assert_eq!(c.deposit, dec!(10000));
        assert_eq!(c.limits.max_order_usd, dec!(500));
        assert_eq!(c.limits.max_position_usd, dec!(5000));
        assert_eq!(c.on_kill, KillPolicy::Flatten);
        assert_eq!(c.params["spacing_bps"], "12.5");
        assert_eq!(c.latency.values().next().unwrap().market_data_ms, 0);
    }

    #[test]
    fn should_round_trip_through_json_for_storage() {
        let caps = "limits: { max_venue_orders: 6, order_window: { max_orders: 45, secs: 10 },";
        for text in [GOOD.to_owned(), GOOD.replace("limits: {", caps)] {
            let c = InstanceCfg::from_yaml(&text).unwrap();
            let json = serde_json::to_string(&c).unwrap();
            assert_eq!(serde_json::from_str::<InstanceCfg>(&json).unwrap(), c);
            assert_eq!(json.contains("max_venue_orders"), text != GOOD, "an unset cap leaves the stored config as it was");
        }
    }

    #[test]
    fn should_read_the_paper_queue_model_and_store_it_only_when_set() {
        let c = InstanceCfg::from_yaml(GOOD).unwrap();
        assert_eq!(c.paper_queue, QueueModel::CancelsBehind);
        assert!(!serde_json::to_string(&c).unwrap().contains("paper_queue"), "the default leaves the stored config as it was");
        let c = InstanceCfg::from_yaml(&format!("{GOOD}paper_queue: pro_rata\n")).unwrap();
        assert_eq!(c.paper_queue, QueueModel::ProRata);
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<InstanceCfg>(&json).unwrap(), c);
        for (text, want) in [("front", QueueModel::Front), ("through_only", QueueModel::ThroughOnly)] {
            assert_eq!(InstanceCfg::from_yaml(&format!("{GOOD}paper_queue: {text}\n")).unwrap().paper_queue, want);
        }
        assert!(InstanceCfg::from_yaml(&format!("{GOOD}paper_queue: all_ahead\n")).is_err());
    }

    #[test]
    fn should_read_paper_cross_fill_and_store_it_only_when_on() {
        let c = InstanceCfg::from_yaml(GOOD).unwrap();
        assert!(!c.paper_cross_fill);
        assert!(!serde_json::to_string(&c).unwrap().contains("paper_cross_fill"), "off leaves the stored config as it was");
        let c = InstanceCfg::from_yaml(&format!("{GOOD}paper_cross_fill: true\n")).unwrap();
        assert!(c.paper_cross_fill);
        assert_eq!(serde_json::from_str::<InstanceCfg>(&serde_json::to_string(&c).unwrap()).unwrap(), c);
    }

    #[test]
    fn should_read_the_paper_impact_model_and_store_it_only_when_set() {
        let c = InstanceCfg::from_yaml(GOOD).unwrap();
        assert!(c.paper_impact.is_empty());
        assert!(!serde_json::to_string(&c).unwrap().contains("paper_impact"), "no impact leaves the stored config as it was");
        let c = InstanceCfg::from_yaml(&format!("{GOOD}paper_impact: {{ binance_usdm: {{ a_bps: 0.5, d: 0.4 }} }}\n")).unwrap();
        let m = c.paper_impact.values().next().unwrap();
        assert_eq!((m.a_bps, m.d, m.ref_usd, m.rest_bps), (Decimal::new(5, 1), Decimal::new(4, 1), Decimal::from(100_000), Decimal::ZERO));
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<InstanceCfg>(&json).unwrap(), c);
        assert!(InstanceCfg::from_yaml(&format!("{GOOD}paper_impact: {{ binance_usdm: {{ a_bps: 0.5 }} }}\n")).is_err());
    }

    #[test]
    fn should_read_the_optional_order_caps() {
        let limits = InstanceCfg::from_yaml(&GOOD.replace("limits: {", "limits: { max_venue_orders: 6, order_window: { max_orders: 45, secs: 10 },")).unwrap().limits;
        assert_eq!(limits.max_venue_orders, Some(6));
        assert_eq!(limits.order_window, Some(OrderWindow { max_orders: 45, secs: 10 }));
        let none = InstanceCfg::from_yaml(GOOD).unwrap().limits;
        assert_eq!((none.max_venue_orders, none.order_window), (None, None));
    }

    #[test]
    fn should_name_the_bad_field() {
        for (from, to, field) in [
            ("id: grid-sol", "id: Grid_SOL", "id"),
            ("[\"binance_usdm:SOLUSDT:perp\"]", "[]", "instruments"),
            ("strategy: grid", "strategy: grid\ndeposit: \"0\"", "deposit"),
            ("strategy: grid", "strategy: grid\nstale_ms: 0", "stale_ms"),
            ("fee_tier: { binance_usdm: retail }", "fee_tier: {}", "fee_tier.binance_usdm"),
            ("binance_usdm: retail", "binance_usdm: retail, gate: retail", "fee_tier.gate"),
            ("latency: { binance_usdm:", "latency: { gate:", "latency.binance_usdm"),
            ("max_order_usd: \"500\"", "max_order_usd: \"0\"", "limits.max_order_usd"),
            ("max_order_usd: \"500\"", "daily_loss_pct: \"3\"", "limits.daily_loss_pct"),
            ("max_order_usd: \"500\"", "max_open_orders: 0", "limits.max_open_orders"),
            ("max_order_usd: \"500\"", "max_venue_orders: 0", "limits.max_venue_orders"),
            ("max_order_usd: \"500\"", "order_window: { max_orders: 0, secs: 10 }", "limits.order_window.max_orders"),
            ("max_order_usd: \"500\"", "order_window: { max_orders: 5, secs: 0 }", "limits.order_window.secs"),
        ] {
            let text = GOOD.replace(from, to);
            assert_ne!(text, GOOD, "pattern {from:?} not found");
            assert_eq!(InstanceCfg::from_yaml(&text).unwrap_err().field, field, "{to}");
        }
    }

    #[test]
    fn should_reject_unknown_keys_and_bad_instruments() {
        for (from, to, hint) in [
            ("strategy: grid", "strategy: grid\ndepozit: 5", "depozit"),
            ("max_order_usd:", "max_order_uds:", "max_order_uds"),
            ("SOLUSDT:perp", "SOLUSDT:swap", "swap"),
        ] {
            let err = InstanceCfg::from_yaml(&GOOD.replace(from, to)).unwrap_err();
            assert!(err.message.contains(hint), "{err}");
        }
    }
}
