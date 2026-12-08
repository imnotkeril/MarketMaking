//! Volume profile over a range of prints (F2-08): bid x ask per price
//! bucket, POC and value area.

use std::collections::BTreeMap;

use rust_decimal::Decimal;

use super::footprint::Cell;
use super::{bucket, value_area, Indicator, Print, ValueArea};

#[derive(Debug, Clone)]
pub struct Profile {
    step: Decimal,
    va_share: Decimal,
    /// Prints outside `[from, to)` (ms) are ignored; `None` = open bound.
    from: Option<i64>,
    to: Option<i64>,
    levels: BTreeMap<Decimal, Cell>,
}

/// Profile snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileOut {
    pub levels: BTreeMap<Decimal, Cell>,
    pub va: Option<ValueArea>,
    pub volume: Decimal,
    pub delta: Decimal,
}

impl Profile {
    #[must_use]
    pub const fn new(step: Decimal, va_share: Decimal, from: Option<i64>, to: Option<i64>) -> Self {
        Self { step, va_share, from, to, levels: BTreeMap::new() }
    }
}

impl Indicator for Profile {
    type Output = ProfileOut;

    fn on_print(&mut self, p: &Print) {
        if self.from.is_some_and(|f| p.ts < f) || self.to.is_some_and(|t| p.ts >= t) {
            return;
        }
        self.levels.entry(bucket(p.price, self.step)).or_default().add(p);
    }

    fn output(&self) -> ProfileOut {
        let vol: BTreeMap<Decimal, Decimal> = self.levels.iter().map(|(p, c)| (*p, c.volume())).collect();
        ProfileOut {
            va: value_area(&vol, self.va_share),
            volume: vol.values().copied().sum(),
            delta: self.levels.values().map(Cell::delta).sum(),
            levels: self.levels.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::indicators::testutil::p;
    use rust_decimal_macros::dec;

    #[test]
    fn should_build_range_profile_with_poc_and_value_area() {
        let mut pf = Profile::new(dec!(0.5), dec!(0.7), Some(10), Some(100));
        for x in [
            p(5, "99", "50", true),      // before the range
            p(10, "100.2", "4", true),   // 100.0
            p(11, "100.4", "6", false),  // 100.0 -> 4 x... bid 6, ask 4
            p(12, "100.6", "3", true),   // 100.5
            p(13, "101.1", "2", false),  // 101.0
            p(14, "99.6", "1", true),    // 99.5
            p(100, "100", "50", true),   // at `to` -> excluded
        ] {
            pf.on_print(&x);
        }
        let o = pf.output();
        assert_eq!(o.levels[&dec!(100)], Cell { bid: dec!(6), ask: dec!(4) });
        assert_eq!((o.volume, o.delta), (dec!(16), dec!(0)), "bought 4+3+1, sold 6+2");
        // 10 at 100 (POC); target 11.2 -> up 3 (100.5) = 13.
        let va = o.va.unwrap();
        assert_eq!((va.poc, va.low, va.high), (dec!(100), dec!(100), dec!(100.5)));
    }
}
