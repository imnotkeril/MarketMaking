//! Footprint bars (F2-08): per bar and price bucket the volume traded by sell
//! aggressors (`bid`, hit the bid) and buy aggressors (`ask`, lifted the ask),
//! delta, volume, POC + value area, diagonal imbalances and stacked runs.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use super::{bucket, value_area, Indicator, Print, ValueArea};

/// How a bar closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarSpec {
    /// Fixed time buckets of `ms`, aligned to the epoch (`ts / ms * ms`).
    Time { ms: i64 },
    /// `n` prints per bar.
    Tick { n: u32 },
    /// A bar closes when the next print would make `high - low > range`.
    Range { range: Decimal },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FootprintCfg {
    pub bar: BarSpec,
    /// Price bucket (a multiple of the tick).
    pub step: Decimal,
    /// Diagonal imbalance when one side is >= `ratio` x the other (1.5 = 150 %).
    pub imbalance_ratio: Decimal,
    /// ... and exceeds it by at least this volume.
    pub imbalance_min_diff: Decimal,
    /// Same-side imbalances on this many adjacent buckets = stacked.
    pub stacked_min: usize,
    /// Value-area share (0.7).
    pub va_share: Decimal,
}

impl FootprintCfg {
    #[must_use]
    pub const fn new(bar: BarSpec, step: Decimal) -> Self {
        Self { bar, step, imbalance_ratio: dec!(1.5), imbalance_min_diff: Decimal::ZERO, stacked_min: 3, va_share: dec!(0.7) }
    }
}

/// Volume at one price of a bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cell {
    /// Sell-aggressor volume (traded on the bid).
    pub bid: Decimal,
    /// Buy-aggressor volume (traded on the ask).
    pub ask: Decimal,
}

impl Cell {
    #[must_use]
    pub fn volume(&self) -> Decimal {
        self.bid + self.ask
    }
    #[must_use]
    pub fn delta(&self) -> Decimal {
        self.ask - self.bid
    }
    pub fn add(&mut self, p: &Print) {
        if p.buy {
            self.ask += p.qty;
        } else {
            self.bid += p.qty;
        }
    }
}

/// Imbalance flag of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Imbalance {
    pub price: Decimal,
    /// `true` = buy imbalance (ask at p vs bid at p - step).
    pub buy: bool,
    pub stacked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FootprintBar {
    /// Time of the first print (time bars: the bucket start).
    pub open_ts: i64,
    /// Time of the last print.
    pub close_ts: i64,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub trades: u32,
    pub cells: BTreeMap<Decimal, Cell>,
}

impl FootprintBar {
    fn start(p: &Print, open_ts: i64, step: Decimal) -> Self {
        let mut b = Self {
            open_ts,
            close_ts: p.ts,
            open: p.price,
            high: p.price,
            low: p.price,
            close: p.price,
            trades: 0,
            cells: BTreeMap::new(),
        };
        b.add(p, step);
        b
    }

    fn add(&mut self, p: &Print, step: Decimal) {
        self.close_ts = p.ts;
        self.high = self.high.max(p.price);
        self.low = self.low.min(p.price);
        self.close = p.price;
        self.trades += 1;
        self.cells.entry(bucket(p.price, step)).or_default().add(p);
    }

    #[must_use]
    pub fn volume(&self) -> Decimal {
        self.cells.values().map(Cell::volume).sum()
    }

    #[must_use]
    pub fn delta(&self) -> Decimal {
        self.cells.values().map(Cell::delta).sum()
    }

    /// POC + value area over the bar's cells.
    #[must_use]
    pub fn value_area(&self, share: Decimal) -> Option<ValueArea> {
        let lv: BTreeMap<Decimal, Decimal> = self.cells.iter().map(|(p, c)| (*p, c.volume())).collect();
        value_area(&lv, share)
    }

    /// Diagonal imbalances: buy at `p` when `ask(p) >= ratio * bid(p - step)`,
    /// sell at `p` when `bid(p) >= ratio * ask(p + step)`; both need the
    /// difference >= `min_diff` and a non-zero dominant side. A missing
    /// bucket counts as zero volume. Runs of `stacked_min` or more adjacent
    /// buckets with the same side are flagged `stacked`.
    #[must_use]
    pub fn imbalances(&self, cfg: &FootprintCfg) -> Vec<Imbalance> {
        let get = |p: Decimal| self.cells.get(&p).copied().unwrap_or_default();
        let hit = |strong: Decimal, weak: Decimal| {
            strong > Decimal::ZERO && strong >= weak * cfg.imbalance_ratio && strong - weak >= cfg.imbalance_min_diff
        };
        let mut out = Vec::new();
        for (p, c) in &self.cells {
            if hit(c.ask, get(*p - cfg.step).bid) {
                out.push(Imbalance { price: *p, buy: true, stacked: false });
            }
            if hit(c.bid, get(*p + cfg.step).ask) {
                out.push(Imbalance { price: *p, buy: false, stacked: false });
            }
        }
        for side in [true, false] {
            let idx: Vec<usize> = (0..out.len()).filter(|&i| out[i].buy == side).collect();
            let mut run_start = 0;
            for k in 0..=idx.len() {
                let breaks = k == idx.len() || (k > 0 && out[idx[k]].price - out[idx[k - 1]].price != cfg.step);
                if breaks {
                    if k - run_start >= cfg.stacked_min {
                        for &i in &idx[run_start..k] {
                            out[i].stacked = true;
                        }
                    }
                    run_start = k;
                }
            }
        }
        out
    }
}

/// Streams prints into footprint bars.
#[derive(Debug, Clone)]
pub struct Footprint {
    cfg: FootprintCfg,
    done: Vec<FootprintBar>,
    cur: Option<FootprintBar>,
}

impl Footprint {
    #[must_use]
    pub const fn new(cfg: FootprintCfg) -> Self {
        Self { cfg, done: Vec::new(), cur: None }
    }

    #[must_use]
    pub const fn cfg(&self) -> &FootprintCfg {
        &self.cfg
    }

    /// Closed bars followed by the forming one.
    #[must_use]
    pub fn bars(&self) -> Vec<FootprintBar> {
        let mut v = self.done.clone();
        v.extend(self.cur.clone());
        v
    }

    /// Consumes the indicator: closed bars + the forming one.
    #[must_use]
    pub fn into_bars(mut self) -> Vec<FootprintBar> {
        self.done.extend(self.cur.take());
        self.done
    }

    fn closes(&self, cur: &FootprintBar, p: &Print) -> bool {
        match self.cfg.bar {
            BarSpec::Time { ms } => ms > 0 && p.ts.div_euclid(ms) * ms != cur.open_ts,
            BarSpec::Tick { n } => cur.trades >= n.max(1),
            BarSpec::Range { range } => cur.high.max(p.price) - cur.low.min(p.price) > range,
        }
    }

    fn open_ts(&self, p: &Print) -> i64 {
        match self.cfg.bar {
            BarSpec::Time { ms } if ms > 0 => p.ts.div_euclid(ms) * ms,
            _ => p.ts,
        }
    }
}

impl Indicator for Footprint {
    type Output = Vec<FootprintBar>;

    fn on_print(&mut self, p: &Print) {
        let step = self.cfg.step;
        match self.cur.take() {
            Some(mut cur) if !self.closes(&cur, p) => {
                cur.add(p, step);
                self.cur = Some(cur);
            }
            prev => {
                self.done.extend(prev);
                self.cur = Some(FootprintBar::start(p, self.open_ts(p), step));
            }
        }
    }

    fn output(&self) -> Vec<FootprintBar> {
        self.bars()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::indicators::testutil::p;

    fn fp(bar: BarSpec, prints: &[Print]) -> Vec<FootprintBar> {
        let mut f = Footprint::new(FootprintCfg::new(bar, dec!(1)));
        for x in prints {
            f.on_print(x);
        }
        f.into_bars()
    }

    #[test]
    fn should_split_bars_by_time_tick_and_range() {
        let pr = [p(1_000, "100", "1", true), p(59_999, "101", "2", false), p(60_000, "102", "3", true), p(125_000, "99", "1", false)];
        let t = fp(BarSpec::Time { ms: 60_000 }, &pr);
        assert_eq!(t.len(), 3);
        assert_eq!((t[0].open_ts, t[0].close_ts, t[0].volume(), t[0].delta()), (0, 59_999, dec!(3), dec!(-1)));
        assert_eq!((t[0].open, t[0].high, t[0].low, t[0].close), (dec!(100), dec!(101), dec!(100), dec!(101)));
        assert_eq!(t[2].open_ts, 120_000);
        let k = fp(BarSpec::Tick { n: 3 }, &pr);
        assert_eq!(k.iter().map(|b| b.trades).collect::<Vec<_>>(), vec![3, 1]);
        // range 2: 100,101,102 fits (2), 99 -> 102-99=3 > 2 -> new bar.
        let r = fp(BarSpec::Range { range: dec!(2) }, &pr);
        assert_eq!(r.iter().map(|b| b.trades).collect::<Vec<_>>(), vec![3, 1]);
    }

    #[test]
    fn should_put_aggressor_volume_on_bid_or_ask_and_find_poc() {
        let pr = [p(0, "100.4", "2", true), p(1, "100.9", "3", false), p(2, "101.2", "1", true), p(3, "101", "4", true)];
        let b = &fp(BarSpec::Tick { n: 100 }, &pr)[0];
        assert_eq!(b.cells[&dec!(100)], Cell { bid: dec!(3), ask: dec!(2) });
        assert_eq!(b.cells[&dec!(101)], Cell { bid: dec!(0), ask: dec!(5) });
        let sum: Decimal = b.cells.values().map(Cell::volume).sum();
        assert_eq!(sum, dec!(10), "cells sum to bar volume");
        let va = b.value_area(dec!(0.7)).unwrap();
        assert_eq!((va.poc, va.low, va.high), (dec!(100), dec!(100), dec!(101)));
    }

    #[test]
    fn should_flag_diagonal_imbalances_and_stacked_runs() {
        // price: bid x ask
        // 105: 1 x 1
        // 104: 0 x 9   ask(104)=9 vs bid(103)=2 -> buy imb
        // 103: 2 x 6   ask(103)=6 vs bid(102)=3 -> buy imb (2x)
        // 102: 3 x 5   ask(102)=5 vs bid(101)=2 -> buy imb (2.5x)
        // 101: 2 x 1   ask(101)=1 vs bid(100)=8 -> none; bid(101)=2 vs ask(102)=5 -> none
        // 100: 8 x 1   bid(100)=8 vs ask(101)=1 -> sell imb
        let mut pr = Vec::new();
        for (px, bid, ask) in [(105, 1, 1), (104, 0, 9), (103, 2, 6), (102, 3, 5), (101, 2, 1), (100, 8, 1)] {
            if bid > 0 {
                pr.push(p(0, &px.to_string(), &bid.to_string(), false));
            }
            pr.push(p(0, &px.to_string(), &ask.to_string(), true));
        }
        let mut cfg = FootprintCfg::new(BarSpec::Tick { n: 1000 }, dec!(1));
        let mut f = Footprint::new(cfg);
        for x in &pr {
            f.on_print(x);
        }
        let bar = &f.bars()[0];
        let im = bar.imbalances(&cfg);
        let buys: Vec<(Decimal, bool)> = im.iter().filter(|i| i.buy).map(|i| (i.price, i.stacked)).collect();
        // 100: ask 1 vs bid(99)=0 and 105: ask 1 vs bid(104)=0 also count (missing / zero side, min diff 0);
        // 102..105 is a run of four -> stacked, 100 stands alone.
        assert_eq!(buys, vec![(dec!(100), false), (dec!(102), true), (dec!(103), true), (dec!(104), true), (dec!(105), true)]);
        let sells: Vec<(Decimal, bool)> = im.iter().filter(|i| !i.buy).map(|i| (i.price, i.stacked)).collect();
        // 105: bid 1 vs ask(106)=0 -> sell imb too (missing bucket = 0).
        assert_eq!(sells, vec![(dec!(100), false), (dec!(105), false)]);
        // min diff 4: 104 (9-2=7) and 100 (8-1=7) stay; 103 (6-3), 102 (5-2), 105 (1-0) go.
        cfg.imbalance_min_diff = dec!(4);
        let im = bar.imbalances(&cfg);
        let buys: Vec<(Decimal, bool)> = im.iter().filter(|i| i.buy).map(|i| (i.price, i.stacked)).collect();
        assert_eq!(buys, vec![(dec!(104), false)], "6-3 and 5-2 are below the min diff, run broken");
        assert_eq!(im.iter().filter(|i| !i.buy).count(), 1, "only 100 (8-1=7)");
    }
}
