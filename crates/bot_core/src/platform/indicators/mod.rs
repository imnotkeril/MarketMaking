//! Shared order-flow indicators (BLUEPRINT `trait Indicator`, F2-08).
//!
//! Deterministic: state changes only through [`Indicator::on_print`], no wall
//! clock, no I/O, `Decimal` arithmetic. The same objects serve the terminal
//! (`/api/tm/footprint`, `/api/tm/profile`) and later strategy plugins, so the
//! owner sees exactly what a plugin sees.

pub mod cluster_search;
pub mod cvd;
pub mod density;
pub mod footprint;
pub mod iceberg;
pub mod profile;

use std::collections::BTreeMap;

use rust_decimal::prelude::FromPrimitive;
use rust_decimal::Decimal;

/// One trade print. `buy` = the aggressor bought (lifted the ask).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Print {
    /// Exchange time, ms.
    pub ts: i64,
    pub price: Decimal,
    pub qty: Decimal,
    pub buy: bool,
}

impl Print {
    /// From recorded / wire floats (prices rounded to 10 dp to drop binary noise).
    #[must_use]
    pub fn from_f64(ts: i64, price: f64, qty: f64, buy: bool) -> Option<Self> {
        Some(Self {
            ts,
            price: Decimal::from_f64(price)?.round_dp(10).normalize(),
            qty: Decimal::from_f64(qty)?.round_dp(10).normalize(),
            buy,
        })
    }

    /// Signed size: + buy aggressor, - sell aggressor.
    #[must_use]
    pub fn signed(&self) -> Decimal {
        if self.buy {
            self.qty
        } else {
            -self.qty
        }
    }
}

/// A stateful stream -> value calculation.
pub trait Indicator {
    type Output;
    /// Feeds one print (in exchange-time order).
    fn on_print(&mut self, p: &Print);
    /// Current value.
    fn output(&self) -> Self::Output;
}

/// Price bucket: `price` floored to a multiple of `step` (`step` <= 0 = raw).
#[must_use]
pub fn bucket(price: Decimal, step: Decimal) -> Decimal {
    if step <= Decimal::ZERO {
        return price;
    }
    ((price / step).floor() * step).normalize()
}

/// Point of control and value-area bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueArea {
    pub poc: Decimal,
    pub low: Decimal,
    pub high: Decimal,
}

/// POC = the level with the most volume (ties -> the lowest price). The value
/// area grows from the POC one level at a time towards the side whose next
/// level has more volume (ties -> up) until it holds `share` of the total.
/// `None` for an empty or zero-volume profile.
#[must_use]
pub fn value_area(levels: &BTreeMap<Decimal, Decimal>, share: Decimal) -> Option<ValueArea> {
    let v: Vec<(Decimal, Decimal)> = levels.iter().map(|(p, q)| (*p, *q)).collect();
    let total: Decimal = v.iter().map(|(_, q)| *q).sum();
    if v.is_empty() || total <= Decimal::ZERO {
        return None;
    }
    let mut poc = 0;
    for (i, (_, q)) in v.iter().enumerate() {
        if *q > v[poc].1 {
            poc = i;
        }
    }
    let (mut lo, mut hi) = (poc, poc);
    let mut acc = v[poc].1;
    let target = total * share;
    while acc < target {
        let up = v.get(hi + 1).map(|x| x.1);
        let down = lo.checked_sub(1).map(|i| v[i].1);
        match (up, down) {
            (Some(u), Some(d)) if d > u => {
                lo -= 1;
                acc += d;
            }
            (Some(u), _) => {
                hi += 1;
                acc += u;
            }
            (None, Some(d)) => {
                lo -= 1;
                acc += d;
            }
            (None, None) => break,
        }
    }
    Some(ValueArea { poc: v[poc].0, low: v[lo].0, high: v[hi].0 })
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::Print;
    use rust_decimal::Decimal;

    pub fn p(ts: i64, price: &str, qty: &str, buy: bool) -> Print {
        Print { ts, price: price.parse::<Decimal>().unwrap(), qty: qty.parse::<Decimal>().unwrap(), buy }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn should_floor_prices_to_the_bucket() {
        assert_eq!(bucket(dec!(100.37), dec!(0.25)), dec!(100.25));
        assert_eq!(bucket(dec!(100.25), dec!(0.25)), dec!(100.25));
        assert_eq!(bucket(dec!(7), dec!(0)), dec!(7));
        let pr = Print::from_f64(1, 0.3, 0.1 + 0.2, true).unwrap();
        assert_eq!((pr.price, pr.qty), (dec!(0.3), dec!(0.3)), "binary noise dropped");
    }

    #[test]
    fn should_find_poc_and_grow_value_area_to_70_percent() {
        // vol: 10:5, 11:10, 12:30 (POC), 13:20, 14:15, 15:20 ; total 100, target 70
        let lv: BTreeMap<Decimal, Decimal> =
            [(10, 5), (11, 10), (12, 30), (13, 20), (14, 15), (15, 20)].into_iter().map(|(p, q)| (Decimal::from(p), Decimal::from(q))).collect();
        // 30 -> up 20 (13) =50 -> up 15 vs down 10 -> 14 =65 -> up 20 vs down 10 -> 15 =85
        let va = value_area(&lv, dec!(0.7)).unwrap();
        assert_eq!((va.poc, va.low, va.high), (dec!(12), dec!(12), dec!(15)));
        // Tie on POC -> lowest price; tie on growth -> up.
        let tie: BTreeMap<Decimal, Decimal> = [(1, 10), (2, 10), (3, 10)].into_iter().map(|(p, q)| (Decimal::from(p), Decimal::from(q))).collect();
        let va = value_area(&tie, dec!(0.5)).unwrap();
        assert_eq!((va.poc, va.low, va.high), (dec!(1), dec!(1), dec!(2)));
        assert!(value_area(&BTreeMap::new(), dec!(0.7)).is_none());
    }
}
