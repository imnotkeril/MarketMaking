//! Fee, rebate and binary-contract fee model (platform BLUEPRINT ADR-P4).
//!
//! Fees are data: one [`FeeSchedule`] per venue, loaded from
//! `config/fees/<venue>.yaml` by the binaries (this crate stays parser-free:
//! the types are plain serde). Rates are in basis points of notional; a
//! negative maker rate is a rebate paid to the maker. Every schedule must
//! carry a `retail` tier: reports always print it next to the chosen tier.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::market::VenueId;
use crate::types::BotError;

/// Tier id every schedule must define (entry tier, no token discount, no promo).
pub const RETAIL: &str = "retail";

/// Group name that matches every symbol not listed in another group.
pub const DEFAULT_GROUP: &str = "default";

/// Liquidity role of a fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Maker,
    Taker,
}

/// A rate that is either flat or differs by symbol group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Rate {
    Flat(Decimal),
    ByGroup(BTreeMap<String, Decimal>),
}

impl Rate {
    fn resolve(&self, group: &str) -> Option<Decimal> {
        match self {
            Self::Flat(v) => Some(*v),
            Self::ByGroup(m) => m.get(group).or_else(|| m.get(DEFAULT_GROUP)).copied(),
        }
    }
}

/// One fee tier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeeTier {
    pub id: String,
    pub maker_bps: Rate,
    pub taker_bps: Rate,
    /// Human-readable qualification (`>= $100M 30d`), for reports.
    #[serde(default)]
    pub requirement: Option<String>,
    /// `true` for tiers we can never reach in paper (MM programs): reported
    /// as what-if only.
    #[serde(default)]
    pub what_if: bool,
}

/// Per-symbol override (zero-fee pairs, special-rate pairs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SymbolOverride {
    pub symbol: String,
    #[serde(default)]
    pub maker_bps: Option<Decimal>,
    #[serde(default)]
    pub taker_bps: Option<Decimal>,
    /// Tiers the override applies to; empty = all tiers.
    #[serde(default)]
    pub tiers: Vec<String>,
}

/// Price-dependent fee of binary contracts:
/// `fee = multiplier * coef * contracts * p * (1 - p)` in dollars, optionally
/// rounded up to the cent (Kalshi). Polymarket uses the same shape with a
/// per-category `coef` and a zero maker coefficient.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BinaryFee {
    pub taker_coef: Decimal,
    pub maker_coef: Decimal,
    /// Taker multiplier `M` (1 unless the market says otherwise).
    #[serde(default = "one")]
    pub taker_multiplier: Decimal,
    /// Maker multiplier (Kalshi: 0 unless the market lists maker fees).
    #[serde(default)]
    pub maker_multiplier: Decimal,
    /// Round each fee up to the next cent.
    #[serde(default)]
    pub round_up_cents: bool,
}

const fn one() -> Decimal {
    Decimal::ONE
}

impl BinaryFee {
    /// Fee in dollars for `contracts` at price `p` (dollars, `0..=1`).
    /// Negative results never occur: the formula is clamped at zero.
    #[must_use]
    pub fn fee(&self, role: Role, contracts: Decimal, p: Decimal) -> Decimal {
        let (m, coef) = match role {
            Role::Taker => (self.taker_multiplier, self.taker_coef),
            Role::Maker => (self.maker_multiplier, self.maker_coef),
        };
        let raw = (m * coef * contracts * p * (Decimal::ONE - p)).max(Decimal::ZERO);
        if self.round_up_cents {
            (raw * Decimal::ONE_HUNDRED).ceil() / Decimal::ONE_HUNDRED
        } else {
            raw
        }
    }
}

/// Resolved maker/taker rates for one symbol and tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeeRates {
    pub maker_bps: Decimal,
    pub taker_bps: Decimal,
}

impl FeeRates {
    /// Rate for a role, in bps.
    #[must_use]
    pub const fn bps(&self, role: Role) -> Decimal {
        match role {
            Role::Maker => self.maker_bps,
            Role::Taker => self.taker_bps,
        }
    }

    /// Fee in quote units for a fill of `notional`; negative = rebate received.
    #[must_use]
    pub fn fee(&self, role: Role, notional: Decimal) -> Decimal {
        notional * self.bps(role) / Decimal::from(10_000)
    }
}

/// Fee schedule of one venue product line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeeSchedule {
    pub venue: VenueId,
    /// Date the numbers were read (`YYYY-MM-DD`).
    pub checked: String,
    pub source: String,
    /// Symbol groups (`group1: [BTCUSDT, ...]`); unlisted symbols fall into
    /// [`DEFAULT_GROUP`].
    #[serde(default)]
    pub groups: BTreeMap<String, Vec<String>>,
    pub tiers: Vec<FeeTier>,
    #[serde(default)]
    pub overrides: Vec<SymbolOverride>,
    /// Present for binary-contract venues; bps tiers are then informational.
    #[serde(default)]
    pub binary: Option<BinaryFee>,
}

impl FeeSchedule {
    /// Checks the invariants: a `retail` tier, unique tier ids, group-keyed
    /// rates only use known groups, overrides name known tiers.
    ///
    /// # Errors
    /// [`BotError::ConfigError`] describing the first violation.
    pub fn validate(&self) -> Result<(), BotError> {
        let err = |m: String| Err(BotError::ConfigError(format!("fees {}: {m}", self.venue)));
        if self.tier(RETAIL).is_none() {
            return err("missing tier `retail`".into());
        }
        for (i, t) in self.tiers.iter().enumerate() {
            if self.tiers[..i].iter().any(|o| o.id == t.id) {
                return err(format!("duplicate tier {:?}", t.id));
            }
            for rate in [&t.maker_bps, &t.taker_bps] {
                if let Rate::ByGroup(m) = rate {
                    if let Some(g) = m.keys().find(|g| g.as_str() != DEFAULT_GROUP && !self.groups.contains_key(*g)) {
                        return err(format!("tier {:?} uses unknown group {g:?}", t.id));
                    }
                    if !m.contains_key(DEFAULT_GROUP) && !self.groups.keys().all(|g| m.contains_key(g)) {
                        return err(format!("tier {:?} misses a group rate and has no default", t.id));
                    }
                }
            }
        }
        for o in &self.overrides {
            if let Some(t) = o.tiers.iter().find(|t| self.tier(t).is_none()) {
                return err(format!("override {:?} names unknown tier {t:?}", o.symbol));
            }
        }
        Ok(())
    }

    /// Tier by id.
    #[must_use]
    pub fn tier(&self, id: &str) -> Option<&FeeTier> {
        self.tiers.iter().find(|t| t.id == id)
    }

    /// Group of a symbol.
    #[must_use]
    pub fn group_of(&self, symbol: &str) -> &str {
        self.groups
            .iter()
            .find(|(_, syms)| syms.iter().any(|s| s == symbol))
            .map_or(DEFAULT_GROUP, |(g, _)| g.as_str())
    }

    /// Maker/taker bps for `symbol` at `tier`; overrides win over the tier.
    ///
    /// # Errors
    /// Unknown tier, or a group rate missing for the symbol's group.
    pub fn rates(&self, symbol: &str, tier: &str) -> Result<FeeRates, BotError> {
        let t = self
            .tier(tier)
            .ok_or_else(|| BotError::ConfigError(format!("fees {}: unknown tier {tier:?}", self.venue)))?;
        let group = self.group_of(symbol);
        let missing = || BotError::ConfigError(format!("fees {}: tier {tier:?} has no rate for group {group:?}", self.venue));
        let mut rates = FeeRates {
            maker_bps: t.maker_bps.resolve(group).ok_or_else(missing)?,
            taker_bps: t.taker_bps.resolve(group).ok_or_else(missing)?,
        };
        if let Some(o) = self
            .overrides
            .iter()
            .find(|o| o.symbol == symbol && (o.tiers.is_empty() || o.tiers.iter().any(|x| x == tier)))
        {
            rates.maker_bps = o.maker_bps.unwrap_or(rates.maker_bps);
            rates.taker_bps = o.taker_bps.unwrap_or(rates.taker_bps);
        }
        Ok(rates)
    }

    /// Retail rates for `symbol`.
    ///
    /// # Errors
    /// As [`Self::rates`].
    pub fn retail(&self, symbol: &str) -> Result<FeeRates, BotError> {
        self.rates(symbol, RETAIL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn bybit() -> FeeSchedule {
        serde_json::from_value(serde_json::json!({
            "venue": "bybit_linear",
            "checked": "2026-12-07",
            "source": "test",
            "groups": { "group1": ["BTCUSDT", "ETHUSDT"] },
            "tiers": [
                { "id": "retail", "maker_bps": "2.0", "taker_bps": "5.5" },
                { "id": "mm3", "maker_bps": { "group1": "-0.5", "default": "-0.6" }, "taker_bps": "2.5", "what_if": true }
            ],
            "overrides": [ { "symbol": "PROMOUSDT", "maker_bps": "0", "tiers": ["retail"] } ]
        }))
        .unwrap()
    }

    #[test]
    fn should_resolve_group_rates_and_default_group() {
        let s = bybit();
        s.validate().unwrap();
        assert_eq!(s.rates("BTCUSDT", "mm3").unwrap().maker_bps, dec!(-0.5));
        assert_eq!(s.rates("DOGEUSDT", "mm3").unwrap().maker_bps, dec!(-0.6));
        assert_eq!(s.retail("DOGEUSDT").unwrap(), FeeRates { maker_bps: dec!(2.0), taker_bps: dec!(5.5) });
    }

    #[test]
    fn should_apply_override_only_to_its_tiers() {
        let s = bybit();
        assert_eq!(s.retail("PROMOUSDT").unwrap().maker_bps, dec!(0));
        assert_eq!(s.retail("PROMOUSDT").unwrap().taker_bps, dec!(5.5));
        assert_eq!(s.rates("PROMOUSDT", "mm3").unwrap().maker_bps, dec!(-0.6));
    }

    #[test]
    fn should_return_negative_fee_for_rebate() {
        let s = bybit();
        let r = s.rates("BTCUSDT", "mm3").unwrap();
        // $10,000 maker fill at -0.5 bps = $0.50 received.
        assert_eq!(r.fee(Role::Maker, dec!(10000)), dec!(-0.5));
        assert_eq!(r.fee(Role::Taker, dec!(10000)), dec!(2.5));
    }

    #[test]
    fn should_reject_invalid_schedules() {
        let mut s = bybit();
        s.tiers.retain(|t| t.id != RETAIL);
        assert!(s.validate().is_err(), "no retail");
        let mut s = bybit();
        s.tiers.push(s.tiers[0].clone());
        assert!(s.validate().is_err(), "duplicate tier");
        let mut s = bybit();
        s.tiers[1].maker_bps = Rate::ByGroup(BTreeMap::from([("nope".to_string(), dec!(1))]));
        assert!(s.validate().is_err(), "unknown group");
        let mut s = bybit();
        s.overrides[0].tiers = vec!["vip99".into()];
        assert!(s.validate().is_err(), "override unknown tier");
        assert!(bybit().rates("BTCUSDT", "vip99").is_err());
    }

    #[test]
    fn should_match_kalshi_fee_examples() {
        let kalshi = BinaryFee {
            taker_coef: dec!(0.07),
            maker_coef: dec!(0.0175),
            taker_multiplier: Decimal::ONE,
            maker_multiplier: Decimal::ZERO,
            round_up_cents: true,
        };
        // 100 contracts at 50c: 0.07 * 100 * 0.25 = $1.75.
        assert_eq!(kalshi.fee(Role::Taker, dec!(100), dec!(0.5)), dec!(1.75));
        // 1 contract at 50c: $0.0175 rounds up to $0.02.
        assert_eq!(kalshi.fee(Role::Taker, dec!(1), dec!(0.5)), dec!(0.02));
        // 100 at 99c: 0.07 * 100 * 0.99 * 0.01 = 0.0693 -> $0.07 (Kalshi table).
        assert_eq!(kalshi.fee(Role::Taker, dec!(100), dec!(0.99)), dec!(0.07));
        // Maker multiplier 0 -> free unless the market lists maker fees.
        assert_eq!(kalshi.fee(Role::Maker, dec!(100), dec!(0.5)), dec!(0));
    }

    #[test]
    fn should_match_polymarket_sports_fee() {
        let pm = BinaryFee {
            taker_coef: dec!(0.05),
            maker_coef: Decimal::ZERO,
            taker_multiplier: Decimal::ONE,
            maker_multiplier: Decimal::ZERO,
            round_up_cents: false,
        };
        // Max $1.25 per 100 shares at p = 0.5.
        assert_eq!(pm.fee(Role::Taker, dec!(100), dec!(0.5)), dec!(1.25));
        assert_eq!(pm.fee(Role::Maker, dec!(100), dec!(0.5)), dec!(0));
    }
}
