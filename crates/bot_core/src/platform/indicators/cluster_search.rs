//! Cluster search (F2-11): bars whose volume or |delta| is in the top X % of
//! the bars of the last N days, optionally only up / down candles and only
//! inside a UTC hour range.

use rust_decimal::Decimal;

/// One time bar's totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarStat {
    /// Bar open, ms.
    pub ts: i64,
    pub open: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    pub delta: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Volume,
    /// Absolute delta.
    Delta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Any,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterQuery {
    pub metric: Metric,
    /// Top share in percent (1, 5, 10, 20).
    pub top_pct: u32,
    pub dir: Direction,
    /// UTC hours `[from, to)`; `from > to` wraps midnight; `(0, 24)` = all day.
    pub hours: (u32, u32),
}

fn value(b: &BarStat, m: Metric) -> Decimal {
    match m {
        Metric::Volume => b.volume,
        Metric::Delta => b.delta.abs(),
    }
}

fn hour(ts: i64) -> u32 {
    u32::try_from(ts.div_euclid(3_600_000).rem_euclid(24)).unwrap_or(0)
}

fn in_hours(ts: i64, (from, to): (u32, u32)) -> bool {
    let h = hour(ts);
    if from <= to {
        h >= from && h < to
    } else {
        h >= from || h < to
    }
}

/// Threshold = the metric value of the bar at the top-X % rank among all
/// bars (nearest rank: the `ceil(n x X / 100)`-th largest). Hits = bars at or
/// above it that pass the direction and hour filters, newest first.
#[must_use]
pub fn search(bars: &[BarStat], q: &ClusterQuery) -> (Decimal, Vec<BarStat>) {
    if bars.is_empty() {
        return (Decimal::ZERO, Vec::new());
    }
    let mut vals: Vec<Decimal> = bars.iter().map(|b| value(b, q.metric)).collect();
    vals.sort_by(|a, b| b.cmp(a));
    let pct = u64::from(q.top_pct.clamp(1, 100));
    let n = vals.len() as u64;
    let rank = usize::try_from((n * pct).div_ceil(100).max(1)).unwrap_or(1);
    let thr = vals[rank.min(vals.len()) - 1];
    let mut hits: Vec<BarStat> = bars
        .iter()
        .filter(|b| value(b, q.metric) >= thr)
        .filter(|b| match q.dir {
            Direction::Any => true,
            Direction::Up => b.close > b.open,
            Direction::Down => b.close < b.open,
        })
        .filter(|b| in_hours(b.ts, q.hours))
        .copied()
        .collect();
    hits.sort_by_key(|b| std::cmp::Reverse(b.ts));
    (thr, hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn bar(i: i64, vol: i64, delta: i64, up: bool) -> BarStat {
        let (open, close) = if up { (dec!(100), dec!(101)) } else { (dec!(101), dec!(100)) };
        BarStat { ts: i * 3_600_000, open, close, volume: Decimal::from(vol), delta: Decimal::from(delta) }
    }

    #[test]
    fn should_take_the_top_percentile_by_volume_and_abs_delta() {
        // 20 bars, volumes 1..=20; top 10 % = 2 bars -> threshold 19.
        let bars: Vec<BarStat> = (1..=20).map(|v| bar(v, v, if v % 2 == 0 { v } else { -v }, v % 2 == 0)).collect();
        let q = ClusterQuery { metric: Metric::Volume, top_pct: 10, dir: Direction::Any, hours: (0, 24) };
        let (thr, hits) = search(&bars, &q);
        assert_eq!(thr, dec!(19));
        assert_eq!(hits.iter().map(|b| b.volume).collect::<Vec<_>>(), vec![dec!(20), dec!(19)], "newest first");
        // top 5 % of 20 = 1 bar; by |delta| the -19 counts like +19.
        let (thr, hits) = search(&bars, &ClusterQuery { top_pct: 5, metric: Metric::Delta, ..q });
        assert_eq!((thr, hits.len()), (dec!(20), 1));
        let (thr, _) = search(&bars, &ClusterQuery { top_pct: 20, metric: Metric::Delta, ..q });
        assert_eq!(thr, dec!(17));
        // Direction: of 20 (up) and 19 (down) only the down one.
        let (_, hits) = search(&bars, &ClusterQuery { dir: Direction::Down, ..q });
        assert_eq!(hits.iter().map(|b| b.volume).collect::<Vec<_>>(), vec![dec!(19)]);
    }

    #[test]
    fn should_filter_by_utc_hours_with_wrap() {
        // Bars at hours 0..24 with equal volume: top 100 % = all.
        let bars: Vec<BarStat> = (0..24).map(|h| bar(h, 5, 1, true)).collect();
        let q = ClusterQuery { metric: Metric::Volume, top_pct: 100, dir: Direction::Any, hours: (13, 16) };
        assert_eq!(search(&bars, &q).1.len(), 3);
        let q = ClusterQuery { hours: (22, 2), ..q };
        let mut hs: Vec<u32> = search(&bars, &q).1.iter().map(|b| hour(b.ts)).collect();
        hs.sort_unstable();
        assert_eq!(hs, vec![0, 1, 22, 23]);
        assert!(search(&[], &q).1.is_empty());
    }
}
