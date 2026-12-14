//! Order-flow data for the terminal (F2-08): a live ring of prints per
//! watched symbol (fed by the engine) joined with recorded `pf_trades`
//! history, run through the shared indicators into footprint / profile DTOs.
//! Symbols the platform does not record get their history before the ring
//! from the venue's public `aggTrades` (see [`super::backfill`]).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use dashboard_api::serializers::{TmClusterDto, TmClustersDto, TmFootprintDto, TmFpBarDto, TmFpCellDto, TmProfileDto};
use dashboard_api::terminal::{ClusterQuery, ClustersFn, FlowQuery, FootprintFn, ProfileFn};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::{PgPool, Row};

use crate::platform::indicators::cluster_search::{self, BarStat, Direction, Metric};
use crate::platform::indicators::cvd;
use crate::platform::indicators::footprint::{BarSpec, Footprint, FootprintBar, FootprintCfg};
use crate::platform::indicators::profile::Profile;
use crate::platform::indicators::{Indicator, Print};
use crate::platform::terminal::backfill::{Backfill, BackfillError};

/// Live prints kept per symbol.
const RING_KEEP_MS: i64 = 6 * 3_600_000;
const RING_MAX: usize = 3_000_000;
/// Recorded rows read per request.
const DB_MAX_ROWS: i64 = 2_500_000;
/// Auto step aims at this many buckets over a typical bar (footprint) or the window (profile).
const AUTO_ROWS_BAR: i64 = 24;
const AUTO_ROWS_PROFILE: i64 = 120;

/// Live prints per symbol, shared by the engine (writer) and the API (reader).
#[derive(Debug, Default)]
pub struct PrintRing {
    inner: Mutex<HashMap<String, VecDeque<Print>>>,
    /// Open-interest samples `(ts, qty)` per symbol.
    oi: Mutex<HashMap<String, VecDeque<(i64, Decimal)>>>,
}

impl PrintRing {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Appends a print; drops prints older than 6 h or past the cap.
    pub fn push(&self, symbol: &str, p: Print) {
        let Ok(mut m) = self.inner.lock() else { return };
        let q = m.entry(symbol.to_string()).or_default();
        q.push_back(p);
        while q.len() > RING_MAX || q.front().is_some_and(|f| f.ts < p.ts - RING_KEEP_MS) {
            q.pop_front();
        }
    }

    /// Appends an open-interest sample (same retention as prints).
    pub fn push_oi(&self, symbol: &str, ts: i64, qty: Decimal) {
        let Ok(mut m) = self.oi.lock() else { return };
        let q = m.entry(symbol.to_string()).or_default();
        q.push_back((ts, qty));
        while q.front().is_some_and(|f| f.0 < ts - RING_KEEP_MS) {
            q.pop_front();
        }
    }

    /// Open-interest samples in `[from, to)` and the first sample time.
    #[must_use]
    pub fn oi_range(&self, symbol: &str, from: i64, to: i64) -> (Vec<(i64, Decimal)>, Option<i64>) {
        let Ok(m) = self.oi.lock() else { return (Vec::new(), None) };
        let Some(q) = m.get(symbol) else { return (Vec::new(), None) };
        (q.iter().filter(|(t, _)| *t >= from && *t < to).copied().collect(), q.front().map(|x| x.0))
    }

    /// Forgets a symbol (its feed stopped: later prints would leave a hole).
    pub fn drop_symbol(&self, symbol: &str) {
        if let Ok(mut m) = self.inner.lock() {
            m.remove(symbol);
        }
        if let Ok(mut m) = self.oi.lock() {
            m.remove(symbol);
        }
    }

    /// Prints in `[from, to)` and the time of the ring's first print.
    #[must_use]
    pub fn range(&self, symbol: &str, from: i64, to: i64) -> (Vec<Print>, Option<i64>) {
        let Ok(m) = self.inner.lock() else { return (Vec::new(), None) };
        let Some(q) = m.get(symbol) else { return (Vec::new(), None) };
        let first = q.front().map(|p| p.ts);
        let start = q.partition_point(|p| p.ts < from);
        (q.range(start..).take_while(|p| p.ts < to).copied().collect(), first)
    }
}

/// Where prints come from.
#[derive(Clone)]
pub struct FlowSource {
    pub ring: Arc<PrintRing>,
    pub pool: Option<PgPool>,
    pub venue: String,
    /// REST history for symbols with no recorded trades in the window.
    pub backfill: Option<Arc<Backfill>>,
}

/// Shortest gap before the ring worth a REST backfill.
const BACKFILL_MIN_MS: i64 = 60_000;

async fn recorded(pool: &PgPool, venue: &str, symbol: &str, from: i64, to: i64) -> Result<Vec<Print>, String> {
    let rows = sqlx::query(
        "SELECT (EXTRACT(EPOCH FROM ts) * 1000)::BIGINT AS ms, px, qty, side FROM pf_trades \
         WHERE venue = $1 AND symbol = $2 AND ts >= to_timestamp($3::double precision / 1000) \
         AND ts < to_timestamp($4::double precision / 1000) ORDER BY ts LIMIT $5",
    )
    .bind(venue)
    .bind(symbol)
    .bind(from)
    .bind(to)
    .bind(DB_MAX_ROWS)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("pf_trades: {e}"))?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let side: String = r.try_get("side").map_err(|e| e.to_string())?;
        if let Some(p) = Print::from_f64(
            r.try_get("ms").map_err(|e| e.to_string())?,
            r.try_get("px").map_err(|e| e.to_string())?,
            r.try_get("qty").map_err(|e| e.to_string())?,
            side.eq_ignore_ascii_case("buy"),
        ) {
            out.push(p);
        }
    }
    Ok(out)
}

async fn recorded_oi(pool: &PgPool, venue: &str, symbol: &str, from: i64, to: i64) -> Result<Vec<(i64, Decimal)>, String> {
    let rows = sqlx::query(
        "SELECT (EXTRACT(EPOCH FROM ts) * 1000)::BIGINT AS ms, qty FROM pf_oi          WHERE venue = $1 AND symbol = $2 AND ts >= to_timestamp($3::double precision / 1000)          AND ts < to_timestamp($4::double precision / 1000) ORDER BY ts LIMIT 200000",
    )
    .bind(venue)
    .bind(symbol)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("pf_oi: {e}"))?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let ms: i64 = r.try_get("ms").map_err(|e| e.to_string())?;
        let q: f64 = r.try_get("qty").map_err(|e| e.to_string())?;
        if let Ok(d) = Decimal::try_from(q) {
            out.push((ms, d));
        }
    }
    Ok(out)
}

impl FlowSource {
    /// Open-interest samples: recorded up to the first live sample, then live.
    ///
    /// # Errors
    /// On a database error.
    pub async fn oi(&self, symbol: &str, from: i64, to: i64) -> Result<Vec<(i64, Decimal)>, String> {
        let (live, first) = self.ring.oi_range(symbol, from, to);
        let db_to = first.map_or(to, |f| f.clamp(from, to));
        let mut out = match &self.pool {
            Some(pool) if db_to > from => recorded_oi(pool, &self.venue, symbol, from, db_to).await?,
            _ => Vec::new(),
        };
        out.extend(live);
        Ok(out)
    }

    /// Recorded prints up to the ring's first live print, then the ring. A
    /// symbol with no recorded trades there gets the venue's REST history; the
    /// source ends in `(partial)` while trades of that history are missing.
    ///
    /// # Errors
    /// On a database error.
    pub async fn prints(&self, symbol: &str, from: i64, to: i64) -> Result<(Vec<Print>, String), String> {
        let (live, first) = self.ring.range(symbol, from, to);
        let db_to = first.map_or(to, |f| f.clamp(from, to));
        let mut out = match &self.pool {
            Some(pool) if db_to > from => recorded(pool, &self.venue, symbol, from, db_to).await?,
            _ => Vec::new(),
        };
        let mut hist = "recorded";
        let mut partial = false;
        if out.is_empty() && db_to - from >= BACKFILL_MIN_MS {
            if let Some(bf) = &self.backfill {
                match bf.prints(symbol, from, db_to, first.is_some_and(|f| f <= to)).await {
                    Ok(h) => {
                        out = h.prints;
                        partial = !h.complete;
                        hist = "rest";
                    }
                    Err(e) => {
                        partial = true;
                        match e {
                            // the budget logs the start of a pause, once
                            BackfillError::Held(_) => tracing::debug!(symbol, error = %e, "footprint backfill on hold"),
                            BackfillError::Venue(_) => tracing::warn!(symbol, error = %e, "footprint backfill failed"),
                        }
                    }
                }
            }
        }
        let source = match (out.is_empty(), live.is_empty()) {
            (false, false) if hist == "rest" => "rest+live",
            (false, true) if hist == "rest" => "rest",
            (false, false) => "recorded+live",
            (false, true) => "recorded",
            (true, false) => "live",
            (true, true) => "none",
        };
        out.extend(live);
        Ok((out, if partial { format!("{source} (partial)") } else { source.to_string() }))
    }
}

fn f(d: Decimal) -> f64 {
    d.to_f64().unwrap_or(0.0)
}

/// Parses a bar spec (`1m`, `t500`, `r20` = 20 ticks).
#[must_use]
pub fn bar_spec(bar: &str, tick: Decimal) -> Option<BarSpec> {
    let mins = |m: i64| Some(BarSpec::Time { ms: m * 60_000 });
    match bar {
        "1m" => mins(1),
        "5m" => mins(5),
        "15m" => mins(15),
        "30m" => mins(30),
        "1h" => mins(60),
        _ => {
            let n: u32 = bar.get(1..)?.parse().ok().filter(|n| *n > 0)?;
            match bar.as_bytes()[0] {
                b't' => Some(BarSpec::Tick { n }),
                b'r' => Some(BarSpec::Range { range: tick * Decimal::from(n) }),
                _ => None,
            }
        }
    }
}

/// Smallest "nice" tick multiple (1, 2, 5 x 10^k) with `span / step <= rows`.
#[must_use]
pub fn nice_step(span: Decimal, tick: Decimal, rows: i64) -> Decimal {
    if tick <= Decimal::ZERO {
        return Decimal::ONE;
    }
    let need = span / tick / Decimal::from(rows.max(1));
    let mut base = Decimal::ONE;
    loop {
        for m in [dec!(1), dec!(2), dec!(5)] {
            if base * m >= need || base * m >= dec!(1_000_000) {
                return tick * base * m;
            }
        }
        base *= dec!(10);
    }
}

fn median_range(prints: &[Print], bar: BarSpec) -> Decimal {
    // A bucket as wide as the price keeps one cell per bar: only the range matters here.
    let mut fp = Footprint::new(FootprintCfg::new(bar, dec!(1_000_000_000)));
    for p in prints {
        fp.on_print(p);
    }
    let mut probe: Vec<Decimal> = fp.into_bars().iter().map(|b| b.high - b.low).collect();
    probe.sort();
    probe.get(probe.len() / 2).copied().unwrap_or_default()
}

fn cells(b: &FootprintBar, cfg: &FootprintCfg) -> Vec<TmFpCellDto> {
    let imb = b.imbalances(cfg);
    b.cells
        .iter()
        .map(|(p, c)| {
            let flag = imb.iter().filter(|i| i.price == *p).fold(0_i8, |acc, i| {
                let v: i8 = match (i.buy, i.stacked) {
                    (true, true) => 2,
                    (true, false) => 1,
                    (false, true) => -2,
                    (false, false) => -1,
                };
                if acc == 0 || v.abs() > acc.abs() { v } else { acc }
            });
            TmFpCellDto { p: f(*p), b: f(c.bid), a: f(c.ask), imb: flag }
        })
        .collect()
}

/// Builds the footprint answer from prints.
///
/// # Errors
/// On a bad bar spec or tick.
pub fn footprint_dto(q: &FlowQuery, prints: &[Print], oi: &[(i64, Decimal)], source: String) -> Result<TmFootprintDto, String> {
    let tick: Decimal = q.tick.parse().map_err(|_| "bad tick")?;
    let bar = bar_spec(&q.bar, tick).ok_or("bad bar")?;
    let step = if q.step_ticks > 0 { tick * Decimal::from(q.step_ticks) } else { nice_step(median_range(prints, bar), tick, AUTO_ROWS_BAR) };
    let cfg = FootprintCfg::new(bar, step);
    let mut fp = Footprint::new(cfg);
    for p in prints {
        fp.on_print(p);
    }
    let bars = fp.into_bars();
    let cvd = cvd::from_bars(&bars, q.cvd_reset_day);
    let out = bars
        .iter()
        .zip(cvd)
        .map(|(b, c)| {
            let va = b.value_area(cfg.va_share);
            TmFpBarDto {
                t: b.open_ts,
                te: b.close_ts,
                o: f(b.open),
                h: f(b.high),
                l: f(b.low),
                c: f(b.close),
                v: f(b.volume()),
                d: f(c.delta),
                cvd: f(c.cum),
                oi: oi_at(oi, b.close_ts).map(f),
                n: b.trades,
                poc: va.map_or(0.0, |v| f(v.poc)),
                va_lo: va.map_or(0.0, |v| f(v.low)),
                va_hi: va.map_or(0.0, |v| f(v.high)),
                cells: cells(b, &cfg),
            }
        })
        .collect();
    Ok(TmFootprintDto {
        symbol: q.symbol.clone(),
        bar: q.bar.clone(),
        step: f(step),
        from: q.from_ms,
        to: q.to_ms,
        prints: prints.len() as u64,
        source,
        bars: out,
    })
}

/// Last open-interest sample at or before `ts` (samples in time order).
fn oi_at(oi: &[(i64, Decimal)], ts: i64) -> Option<Decimal> {
    let i = oi.partition_point(|(t, _)| *t <= ts);
    i.checked_sub(1).map(|i| oi[i].1)
}

/// Builds the profile answer from prints.
///
/// # Errors
/// On a bad tick.
pub fn profile_dto(q: &FlowQuery, prints: &[Print], source: String) -> Result<TmProfileDto, String> {
    let tick: Decimal = q.tick.parse().map_err(|_| "bad tick")?;
    let step = if q.step_ticks > 0 {
        tick * Decimal::from(q.step_ticks)
    } else {
        let hi = prints.iter().map(|p| p.price).max().unwrap_or_default();
        let lo = prints.iter().map(|p| p.price).min().unwrap_or_default();
        nice_step(hi - lo, tick, AUTO_ROWS_PROFILE)
    };
    let mut pf = Profile::new(step, dec!(0.7), Some(q.from_ms), Some(q.to_ms));
    for p in prints {
        pf.on_print(p);
    }
    let o = pf.output();
    Ok(TmProfileDto {
        symbol: q.symbol.clone(),
        step: f(step),
        from: q.from_ms,
        to: q.to_ms,
        prints: prints.len() as u64,
        source,
        v: f(o.volume),
        d: f(o.delta),
        poc: o.va.map_or(0.0, |v| f(v.poc)),
        va_lo: o.va.map_or(0.0, |v| f(v.low)),
        va_hi: o.va.map_or(0.0, |v| f(v.high)),
        levels: o.levels.iter().map(|(p, c)| TmFpCellDto { p: f(*p), b: f(c.bid), a: f(c.ask), imb: 0 }).collect(),
    })
}

/// The API's footprint and profile functions over `src`.
#[must_use]
pub fn handlers(src: FlowSource) -> (FootprintFn, ProfileFn) {
    let s1 = src.clone();
    let fp: FootprintFn = Arc::new(move |q: FlowQuery| {
        let s = s1.clone();
        Box::pin(async move {
            let (prints, source) = s.prints(&q.symbol, q.from_ms, q.to_ms).await?;
            // OI from a minute before the window so the first bar has a value.
            let oi = s.oi(&q.symbol, q.from_ms - 60_000, q.to_ms).await.unwrap_or_default();
            tokio::task::spawn_blocking(move || footprint_dto(&q, &prints, &oi, source)).await.map_err(|e| e.to_string())?
        })
    });
    let pf: ProfileFn = Arc::new(move |q: FlowQuery| {
        let s = src.clone();
        Box::pin(async move {
            let (prints, source) = s.prints(&q.symbol, q.from_ms, q.to_ms).await?;
            tokio::task::spawn_blocking(move || profile_dto(&q, &prints, source)).await.map_err(|e| e.to_string())?
        })
    });
    (fp, pf)
}

/// Bar totals from recorded trades (`TimescaleDB` `time_bucket`).
async fn bar_stats(pool: &PgPool, venue: &str, symbol: &str, bucket: &str, days: u32) -> Result<Vec<BarStat>, String> {
    let rows = sqlx::query(
        "SELECT (EXTRACT(EPOCH FROM time_bucket($3::text::interval, ts)) * 1000)::BIGINT AS ms,          first(px, ts) AS o, last(px, ts) AS c, sum(qty) AS v,          sum(CASE WHEN side = 'buy' THEN qty ELSE -qty END) AS d          FROM pf_trades WHERE venue = $1 AND symbol = $2 AND ts >= now() - ($4::int * INTERVAL '1 day')          GROUP BY 1 ORDER BY 1",
    )
    .bind(venue)
    .bind(symbol)
    .bind(bucket)
    .bind(i32::try_from(days).unwrap_or(1))
    .fetch_all(pool)
    .await
    .map_err(|e| format!("pf_trades bars: {e}"))?;
    let dec = |r: &sqlx::postgres::PgRow, k: &str| -> Result<Decimal, String> {
        let v: f64 = r.try_get(k).map_err(|e| e.to_string())?;
        Ok(Decimal::try_from(v).unwrap_or_default().round_dp(8))
    };
    rows.iter()
        .map(|r| {
            Ok(BarStat {
                ts: r.try_get("ms").map_err(|e| e.to_string())?,
                open: dec(r, "o")?,
                close: dec(r, "c")?,
                volume: dec(r, "v")?,
                delta: dec(r, "d")?,
            })
        })
        .collect()
}

type BarCache = Mutex<HashMap<(String, String, u32), (std::time::Instant, Arc<Vec<BarStat>>)>>;
const CLUSTER_CACHE: std::time::Duration = std::time::Duration::from_mins(2);
const CLUSTER_MAX_HITS: usize = 500;

/// Builds the cluster-search answer from bar totals.
#[must_use]
pub fn clusters_dto(q: &ClusterQuery, bars: &[BarStat]) -> TmClustersDto {
    let cq = cluster_search::ClusterQuery {
        metric: if q.metric == "delta" { Metric::Delta } else { Metric::Volume },
        top_pct: q.top,
        dir: match q.dir.as_str() {
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => Direction::Any,
        },
        hours: (q.from_h, q.to_h),
    };
    let (thr, hits) = cluster_search::search(bars, &cq);
    TmClustersDto {
        symbol: q.symbol.clone(),
        bar: q.bar.clone(),
        days: q.days,
        metric: q.metric.clone(),
        top: q.top,
        threshold: f(thr),
        scanned: bars.len() as u64,
        hits: hits
            .iter()
            .take(CLUSTER_MAX_HITS)
            .map(|b| TmClusterDto { t: b.ts, o: f(b.open), c: f(b.close), v: f(b.volume), d: f(b.delta) })
            .collect(),
    }
}

/// The API's cluster-search function (recorded instruments only; bar totals cached 2 min).
#[must_use]
pub fn clusters_handler(src: FlowSource) -> ClustersFn {
    let cache: Arc<BarCache> = Arc::new(Mutex::new(HashMap::new()));
    Arc::new(move |q: ClusterQuery| {
        let src = src.clone();
        let cache = cache.clone();
        Box::pin(async move {
            let key = (q.symbol.clone(), q.bar.clone(), q.days);
            let hit = cache.lock().ok().and_then(|m| m.get(&key).filter(|(t, _)| t.elapsed() < CLUSTER_CACHE).map(|(_, v)| v.clone()));
            let bars = if let Some(b) = hit {
                b
            } else {
                {
                    let Some(pool) = &src.pool else { return Err("no database".to_string()) };
                    let bucket = match q.bar.as_str() {
                        "1m" => "1 minute",
                        "15m" => "15 minutes",
                        "1h" => "1 hour",
                        _ => "5 minutes",
                    };
                    let b = Arc::new(bar_stats(pool, &src.venue, &q.symbol, bucket, q.days).await?);
                    if let Ok(mut m) = cache.lock() {
                        m.insert(key, (std::time::Instant::now(), b.clone()));
                    }
                    b
                }
            };
            Ok(clusters_dto(&q, &bars))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::indicators::testutil::p;

    fn q(bar: &str, step: u32) -> FlowQuery {
        FlowQuery { symbol: "BTCUSDT".into(), tick: "0.1".into(), bar: bar.into(), step_ticks: step, from_ms: 0, to_ms: 1_000_000, cvd_reset_day: false }
    }

    #[test]
    fn should_keep_ring_window_and_join_ranges() {
        let r = PrintRing::new();
        for t in [10, 20, 30, 40] {
            r.push("X", p(t, "1", "1", true));
        }
        let (v, first) = r.range("X", 15, 40);
        assert_eq!((v.iter().map(|x| x.ts).collect::<Vec<_>>(), first), (vec![20, 30], Some(10)));
        r.push("X", p(RING_KEEP_MS + 25, "1", "1", true));
        assert_eq!(r.range("X", 0, i64::MAX).0.first().map(|x| x.ts), Some(30), "older than 6 h dropped");
        r.drop_symbol("X");
        assert_eq!(r.range("X", 0, i64::MAX).1, None);
    }

    #[test]
    fn should_parse_bars_and_pick_nice_steps() {
        assert_eq!(bar_spec("5m", dec!(0.1)), Some(BarSpec::Time { ms: 300_000 }));
        assert_eq!(bar_spec("t50", dec!(0.1)), Some(BarSpec::Tick { n: 50 }));
        assert_eq!(bar_spec("r20", dec!(0.1)), Some(BarSpec::Range { range: dec!(2.0) }));
        assert_eq!(bar_spec("x5", dec!(0.1)), None);
        assert_eq!(nice_step(dec!(48), dec!(0.1), 24), dec!(2.0), "480 ticks / 24 = 20 ticks");
        assert_eq!(nice_step(dec!(50), dec!(0.1), 24), dec!(5.0), "20.8 -> 50 ticks");
        assert_eq!(nice_step(dec!(0), dec!(0.1), 24), dec!(0.1));
    }

    #[test]
    fn should_build_dtos_whose_cells_sum_to_bar_volume() {
        let pr = vec![p(1_000, "100.0", "1", true), p(2_000, "100.3", "2", false), p(61_000, "101.0", "4", true)];
        let oi = [(500, dec!(10)), (59_000, dec!(12)), (70_000, dec!(13))];
        let fp = footprint_dto(&q("1m", 2), &pr, &oi, "live".into()).unwrap();
        assert_eq!((fp.step, fp.bars.len(), fp.prints), (0.2, 2, 3));
        assert_eq!((fp.bars[0].oi, fp.bars[1].oi), (Some(10.0), Some(12.0)), "last sample at or before the bar's last print");
        let b = &fp.bars[0];
        assert!((b.cells.iter().map(|c| c.a + c.b).sum::<f64>() - b.v).abs() < 1e-9);
        assert_eq!((b.d, b.cvd, fp.bars[1].cvd), (-1.0, -1.0, 3.0));
        let pf = profile_dto(&q("1m", 10), &pr, "live".into()).unwrap();
        assert_eq!((pf.v, pf.d, pf.poc), (7.0, 3.0, 101.0));
    }

    #[tokio::test]
    async fn should_say_when_the_rest_history_is_partial() {
        use crate::platform::terminal::mock_venue::MockVenue;

        let v = MockVenue::start(1_000_000, 10).await;
        let ring = PrintRing::new();
        let src = FlowSource {
            ring: ring.clone(),
            pool: None,
            venue: "binance_usdm".into(),
            backfill: Some(Arc::new(Backfill::at(&v.base, Arc::default()).unwrap())),
        };
        let (from, now) = (v.now() - 100_000, v.now());
        assert_eq!(src.prints("AUSDT", from, now).await.unwrap().1, "rest");
        ring.push("AUSDT", p(now, "1", "1", true));
        let (prints, source) = src.prints("AUSDT", from, now + 1).await.unwrap();
        assert_eq!((prints.len(), source.as_str()), (10_001, "rest+live"));
        assert_eq!(src.prints("AUSDT", now - 10_000_000, now).await.unwrap().1, "rest (partial)", "over the budget");
        v.refuse_after(0, 429, Some("60"));
        assert_eq!(src.prints("BUSDT", from, now).await.unwrap(), (Vec::new(), "none (partial)".to_string()));
    }
}
