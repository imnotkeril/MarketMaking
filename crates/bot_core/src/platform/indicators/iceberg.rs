//! Iceberg suspects (F2-07): at one exact price, aggressors trade more than
//! the level ever showed (`traded >= mult x shown`, `traded >= min_size`)
//! and the level is still standing (it refilled). A level that is simply
//! eaten and disappears is not an iceberg.

use std::collections::HashMap;

use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use super::Print;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IcebergCfg {
    /// Traded volume must reach `mult x` the largest shown size.
    pub mult: Decimal,
    /// ... and at least this much (base asset).
    pub min_size: Decimal,
    /// An episode ends after this long without prints at the price.
    pub idle_ms: i64,
}

impl Default for IcebergCfg {
    fn default() -> Self {
        Self { mult: dec!(2), min_size: Decimal::ZERO, idle_ms: 10_000 }
    }
}

/// One detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Iceberg {
    pub ts: i64,
    pub price: Decimal,
    /// Resting side: `true` = a bid absorbing sells.
    pub bid: bool,
    pub traded: Decimal,
    /// Largest size the level showed during the episode.
    pub shown: Decimal,
    /// Times the level grew back after trades.
    pub refills: u32,
}

#[derive(Debug, Clone, Copy)]
struct Episode {
    shown: Decimal,
    last_shown: Decimal,
    traded: Decimal,
    refills: u32,
    last_ts: i64,
    /// Traded volume at the last report (reported again only after it doubles).
    reported: Decimal,
}

/// Tracks trading episodes per `(price, side)`.
#[derive(Debug, Clone, Default)]
pub struct IcebergDetector {
    cfg: IcebergCfg,
    eps: HashMap<(bool, Decimal), Episode>,
}

impl IcebergDetector {
    #[must_use]
    pub fn new(cfg: IcebergCfg) -> Self {
        Self { cfg, eps: HashMap::new() }
    }

    /// Same episodes, new settings.
    #[must_use]
    pub fn with_cfg(mut self, cfg: IcebergCfg) -> Self {
        self.cfg = cfg;
        self
    }

    /// A print; `shown` = the resting size at its price on the passive side
    /// as the local book holds it right now.
    pub fn on_print(&mut self, p: &Print, shown: Decimal) {
        let key = (!p.buy, p.price);
        let idle = self.cfg.idle_ms;
        let e = self.eps.entry(key).or_insert(Episode {
            shown,
            last_shown: shown,
            traded: Decimal::ZERO,
            refills: 0,
            last_ts: p.ts,
            reported: Decimal::ZERO,
        });
        if p.ts - e.last_ts > idle {
            *e = Episode { shown, last_shown: shown, traded: Decimal::ZERO, refills: 0, last_ts: p.ts, reported: Decimal::ZERO };
        }
        e.shown = e.shown.max(shown);
        e.traded += p.qty;
        e.last_ts = p.ts;
    }

    /// A book update of one exact level (`size` 0 = removed).
    pub fn on_level(&mut self, bid: bool, price: Decimal, size: Decimal) {
        if let Some(e) = self.eps.get_mut(&(bid, price)) {
            if size > e.last_shown && e.traded > Decimal::ZERO {
                e.refills += 1;
            }
            e.last_shown = size;
            e.shown = e.shown.max(size);
        }
    }

    /// Reports episodes that qualify now (`level(bid, price)` = current
    /// resting size) and drops idle ones.
    pub fn poll(&mut self, now: i64, level: impl Fn(bool, Decimal) -> Decimal) -> Vec<Iceberg> {
        let cfg = self.cfg;
        self.eps.retain(|_, e| now - e.last_ts <= cfg.idle_ms);
        let mut out = Vec::new();
        for (&(bid, price), e) in &mut self.eps {
            let standing = level(bid, price) > Decimal::ZERO;
            let enough = e.shown > Decimal::ZERO && e.traded >= e.shown * cfg.mult && e.traded >= cfg.min_size;
            let fresh = e.reported.is_zero() || e.traded >= e.reported * dec!(2);
            if standing && enough && fresh {
                e.reported = e.traded;
                out.push(Iceberg { ts: e.last_ts, price, bid, traded: e.traded, shown: e.shown, refills: e.refills });
            }
        }
        out.sort_by_key(|i| i.price);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::indicators::testutil::p;
    use std::collections::HashMap as Map;

    #[test]
    fn should_flag_a_refilling_level_and_not_a_plain_fill() {
        let mut d = IcebergDetector::new(IcebergCfg { mult: dec!(2), min_size: dec!(5), idle_ms: 10_000 });
        let mut book: Map<(bool, Decimal), Decimal> = Map::new();
        // Iceberg bid at 100 shows 3, sells eat 3, it refills to 3, again, again: 9 traded.
        book.insert((true, dec!(100)), dec!(3));
        for i in 0..3 {
            d.on_print(&p(1_000 + i * 100, "100", "3", false), book[&(true, dec!(100))]);
            d.on_level(true, dec!(100), dec!(0));
            d.on_level(true, dec!(100), dec!(3));
        }
        // Plain ask at 101 shows 4, buys eat 4, it disappears.
        book.insert((false, dec!(101)), dec!(4));
        d.on_print(&p(1_200, "101", "4", true), dec!(4));
        d.on_level(false, dec!(101), dec!(0));
        book.insert((false, dec!(101)), dec!(0));
        let v = d.poll(1_500, |b, px| book.get(&(b, px)).copied().unwrap_or_default());
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!((v[0].price, v[0].bid, v[0].traded, v[0].shown, v[0].refills), (dec!(100), true, dec!(9), dec!(3), 3));
        // Reported once until traded doubles; idle episodes are dropped.
        assert!(d.poll(1_600, |b, px| book.get(&(b, px)).copied().unwrap_or_default()).is_empty());
        assert!(d.poll(20_000, |_, _| dec!(3)).is_empty());
    }

    #[test]
    fn should_respect_min_size_and_ignore_a_pulled_level() {
        let mut d = IcebergDetector::new(IcebergCfg { mult: dec!(2), min_size: dec!(50), idle_ms: 10_000 });
        d.on_print(&p(0, "100", "1", false), dec!(1));
        d.on_print(&p(1, "100", "1", false), dec!(1));
        d.on_print(&p(2, "100", "1", false), dec!(1));
        assert!(d.poll(3, |_, _| dec!(1)).is_empty(), "3 traded < min 50");
        let mut d = IcebergDetector::new(IcebergCfg::default());
        d.on_print(&p(0, "100", "5", true), dec!(1));
        assert!(d.poll(3, |_, _| dec!(0)).is_empty(), "traded 5x shown but the level is gone");
    }
}
