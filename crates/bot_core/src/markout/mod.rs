//! Markouts (F-05): how the aggregated mid moved after each fill.
//!
//! Everything here runs off the trading hot path:
//! * [`AggMid`] keeps the cross-venue aggregated mid (same definition as the
//!   mark in `main`: mean of the fresh per-venue mids, R-08) plus a 250 ms
//!   history and the local arrival time of each fill.
//! * [`OrderMids`] remembers the aggregated mid at quote time per venue
//!   order id, so the fill forwarder can stamp `Fill::mid_at_quote`.
//! * [`job`] reads recent fills from the database, computes the markout at
//!   +1 / 5 / 30 / 60 s from the history and writes `fill_markouts`.
//!
//! Sign: positive = good for us (see [`shared_core::math::markout`]).

pub mod job;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::math::markout::{markout, HORIZONS_S};
use shared_core::types::{Fill, Side, Venue};

use crate::bus::Bus;
use crate::market_data::FreshMids;

/// Spacing of the mid history samples.
pub const SAMPLE_EVERY_MS: u64 = 250;
/// History kept: longest horizon (60 s) plus slack for slow polling.
const HISTORY_SPAN_S: i64 = 150;
/// A sample older than this (relative to the target time) is a feed gap, not
/// the mid at the target: that horizon is skipped.
pub const MAX_SAMPLE_GAP_MS: i64 = 2_000;
/// Default staleness bound of a venue mid (overridden from config in main).
const DEFAULT_STALE_MS: u64 = 1_000;
/// Fills whose local arrival time is remembered.
const ARRIVALS_CAP: usize = 10_000;
/// Orders whose quote-time mid is remembered.
const ORDER_MIDS_CAP: usize = 20_000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A poisoned lock only means another task panicked; the data is still a
    // plain map and fills must keep flowing.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Time-ordered `(ts, mid)` samples.
#[derive(Debug, Default)]
pub struct MidHistory {
    samples: VecDeque<(DateTime<Utc>, Decimal)>,
}

impl MidHistory {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a sample (timestamps must be non-decreasing) and drops those
    /// older than the kept span.
    pub fn push(&mut self, ts: DateTime<Utc>, mid: Decimal) {
        self.samples.push_back((ts, mid));
        let cutoff = ts - Duration::seconds(HISTORY_SPAN_S);
        while self.samples.front().is_some_and(|(t, _)| *t < cutoff) {
            self.samples.pop_front();
        }
    }

    /// The mid in force at `target`: the last sample at or before it, if that
    /// sample is no older than `max_gap_ms`. `None` when the history starts
    /// after `target` (e.g. just restarted) or has a hole there.
    #[must_use]
    pub fn mid_at(&self, target: DateTime<Utc>, max_gap_ms: i64) -> Option<Decimal> {
        // Samples are time-ordered: the partition point is the first sample
        // after `target`, so the one before it is the mid in force.
        let idx = self.samples.partition_point(|(t, _)| *t <= target);
        let (t, mid) = *self.samples.get(idx.checked_sub(1)?)?;
        ((target - t).num_milliseconds() <= max_gap_ms).then_some(mid)
    }
}

/// A fill waiting for its markouts.
#[derive(Debug, Clone)]
pub struct PendingFill {
    pub fill_id: String,
    pub venue: Venue,
    pub side: Side,
    pub size: Decimal,
    pub price: Decimal,
    /// Reference time of the horizons (local arrival when known, else the
    /// fill's own timestamp). Also the row's `ts`.
    pub at: DateTime<Utc>,
    pub ts: DateTime<Utc>,
}

/// One row of `fill_markouts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkoutRow {
    pub fill_id: String,
    pub venue: Venue,
    pub side: Side,
    pub horizon_s: i32,
    pub mid: Decimal,
    pub markout_bps: Decimal,
    pub markout_usd: Decimal,
    /// The fill's persisted timestamp (partition column).
    pub ts: DateTime<Utc>,
}

/// The markouts of `fill` that can be computed now: horizons not in `have`,
/// already elapsed at `now`, with a usable mid in `history`.
#[must_use]
#[allow(clippy::implicit_hasher)] // the only callers use the std hasher
pub fn due_markouts(
    fill: &PendingFill,
    have: &HashSet<i32>,
    now: DateTime<Utc>,
    history: &MidHistory,
) -> Vec<MarkoutRow> {
    HORIZONS_S
        .iter()
        .filter(|h| !have.contains(h))
        .filter_map(|&h| {
            let target = fill.at + Duration::seconds(i64::from(h));
            if target > now {
                return None;
            }
            let mid = history.mid_at(target, MAX_SAMPLE_GAP_MS)?;
            let m = markout(fill.side, fill.price, fill.size, mid);
            Some(MarkoutRow {
                fill_id: fill.fill_id.clone(),
                venue: fill.venue,
                side: fill.side,
                horizon_s: h,
                mid,
                markout_bps: m.bps,
                markout_usd: m.usd,
                ts: fill.ts,
            })
        })
        .collect()
}

#[derive(Default)]
struct AggInner {
    mids: FreshMids,
    history: MidHistory,
    arrivals: HashMap<String, DateTime<Utc>>,
    arrival_order: VecDeque<String>,
}

/// Shared aggregated-mid state (cheap to clone).
#[derive(Clone)]
pub struct AggMid {
    inner: Arc<Mutex<AggInner>>,
    stale_ms: Arc<AtomicU64>,
}

impl Default for AggMid {
    fn default() -> Self {
        Self { inner: Arc::default(), stale_ms: Arc::new(AtomicU64::new(DEFAULT_STALE_MS)) }
    }
}

impl AggMid {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets how old a venue mid may be and still count (`stale_threshold_ms`).
    pub fn set_stale_ms(&self, ms: u64) {
        self.stale_ms.store(ms, Ordering::Relaxed);
    }

    /// Records the latest mid of `venue` (received `now`, local clock).
    pub fn update(&self, venue: Venue, mid: Decimal, now: DateTime<Utc>) {
        lock(&self.inner).mids.update(venue, mid, now);
    }

    /// Aggregated mid now; `None` when no venue is fresh.
    #[must_use]
    pub fn now_mid(&self, now: DateTime<Utc>) -> Option<Decimal> {
        let mid = lock(&self.inner).mids.aggregate(now, self.stale_ms.load(Ordering::Relaxed));
        (mid > Decimal::ZERO).then_some(mid)
    }

    /// Appends the current aggregated mid to the history (no-op when none).
    pub fn sample(&self, now: DateTime<Utc>) {
        let stale_ms = self.stale_ms.load(Ordering::Relaxed);
        let mut g = lock(&self.inner);
        let mid = g.mids.aggregate(now, stale_ms);
        if mid > Decimal::ZERO {
            g.history.push(now, mid);
        }
    }

    /// Remembers when `fill_id` reached the bot (local clock), so horizons are
    /// measured on the same clock as the history even when exchange
    /// timestamps drift.
    pub fn note_arrival(&self, fill_id: &str, at: DateTime<Utc>) {
        let mut g = lock(&self.inner);
        if g.arrivals.insert(fill_id.to_string(), at).is_none() {
            g.arrival_order.push_back(fill_id.to_string());
        }
        while g.arrival_order.len() > ARRIVALS_CAP {
            if let Some(old) = g.arrival_order.pop_front() {
                g.arrivals.remove(&old);
            }
        }
    }

    /// Local arrival time of `fill_id`, if still remembered.
    #[must_use]
    pub fn arrival(&self, fill_id: &str) -> Option<DateTime<Utc>> {
        lock(&self.inner).arrivals.get(fill_id).copied()
    }

    /// Markouts due for `fill` (see [`due_markouts`]).
    #[must_use]
    pub fn due(&self, fill: &PendingFill, have: &HashSet<i32>, now: DateTime<Utc>) -> Vec<MarkoutRow> {
        due_markouts(fill, have, now, &lock(&self.inner).history)
    }
}

#[derive(Default)]
struct OrderMidsInner {
    mids: HashMap<String, Decimal>,
    order: VecDeque<String>,
}

/// Aggregated mid at quote time per venue order id.
#[derive(Clone, Default)]
pub struct OrderMids {
    inner: Arc<Mutex<OrderMidsInner>>,
}

impl OrderMids {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, order_id: &str, mid: Decimal) {
        let mut g = lock(&self.inner);
        if g.mids.insert(order_id.to_string(), mid).is_none() {
            g.order.push_back(order_id.to_string());
        }
        while g.order.len() > ORDER_MIDS_CAP {
            if let Some(old) = g.order.pop_front() {
                g.mids.remove(&old);
            }
        }
    }

    #[must_use]
    pub fn get(&self, order_id: &str) -> Option<Decimal> {
        lock(&self.inner).mids.get(order_id).copied()
    }
}

/// Stamps `mid_at_quote` (from the order) and `mid_at_fill` (aggregated mid
/// now) on a fill leaving the forwarder, and notes its local arrival time.
#[must_use]
pub fn stamp_mids(bus: &Bus, mut fill: Fill) -> Fill {
    let now = Utc::now();
    fill.mid_at_quote = bus.order_mids.get(&fill.order_id);
    fill.mid_at_fill = bus.agg_mid.now_mid(now);
    bus.agg_mid.note_arrival(&fill.fill_id, now);
    fill
}

/// Spawns the task that keeps [`AggMid`] current from the orderbook stream
/// and samples it every [`SAMPLE_EVERY_MS`].
pub fn spawn_agg_mid(bus: &Bus) -> tokio::task::JoinHandle<()> {
    let agg = bus.agg_mid.clone();
    let mut rx = bus.subscribe_orderbook();
    let bus = bus.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(SAMPLE_EVERY_MS));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if bus.is_shutdown() {
                break;
            }
            tokio::select! {
                res = rx.recv() => match res {
                    Ok(ob) => {
                        if let Some(mid) = ob.mid_price() {
                            agg.update(ob.venue, mid, Utc::now());
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                _ = tick.tick() => agg.sample(Utc::now()),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    fn t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-23T10:00:00Z").unwrap().with_timezone(&Utc)
    }

    fn ms(n: i64) -> Duration {
        Duration::milliseconds(n)
    }

    fn history_ramp() -> MidHistory {
        // 2000 + 1 per second for 70 s, sampled every 250 ms.
        let mut h = MidHistory::new();
        for i in 0..=280_i64 {
            h.push(t0() + ms(i * 250), dec!(2000) + Decimal::from(i) / dec!(4));
        }
        h
    }

    fn pending(side: Side) -> PendingFill {
        PendingFill {
            fill_id: "f1".into(),
            venue: Venue::Binance,
            side,
            size: dec!(2),
            price: dec!(2000),
            at: t0(),
            ts: t0(),
        }
    }

    #[test]
    fn mid_at_returns_the_last_sample_at_or_before_the_target() {
        let h = history_ramp();
        assert_eq!(h.mid_at(t0() + ms(1_000), 2_000), Some(dec!(2001)));
        // between samples: the earlier one
        assert_eq!(h.mid_at(t0() + ms(1_100), 2_000), Some(dec!(2001)));
    }

    #[test]
    fn mid_at_is_none_before_the_history_starts_or_across_a_gap() {
        let h = history_ramp();
        assert_eq!(h.mid_at(t0() - ms(1), 2_000), None);
        let mut gappy = MidHistory::new();
        gappy.push(t0(), dec!(2000));
        gappy.push(t0() + ms(10_000), dec!(2005));
        assert_eq!(gappy.mid_at(t0() + ms(5_000), 2_000), None);
        assert_eq!(gappy.mid_at(t0() + ms(10_500), 2_000), Some(dec!(2005)));
    }

    #[test]
    fn only_elapsed_horizons_are_due() {
        let h = history_ramp();
        let at = |s: i64| t0() + Duration::seconds(s) + ms(10);
        assert!(due_markouts(&pending(Side::Buy), &HashSet::new(), at(0), &h).is_empty());
        let horizons = |s: i64| -> Vec<i32> {
            due_markouts(&pending(Side::Buy), &HashSet::new(), at(s), &h).iter().map(|r| r.horizon_s).collect()
        };
        assert_eq!(horizons(3), vec![1]);
        assert_eq!(horizons(6), vec![1, 5]);
        assert_eq!(horizons(31), vec![1, 5, 30]);
        assert_eq!(horizons(61), vec![1, 5, 30, 60]);
    }

    #[test]
    fn markout_uses_the_mid_at_fill_time_plus_horizon_with_the_right_sign() {
        let h = history_ramp();
        let now = t0() + Duration::seconds(61);
        // ramp: mid at +5 s = 2005; buy @2000 x2 -> +10 usd, +25 bps
        let buy = due_markouts(&pending(Side::Buy), &HashSet::new(), now, &h);
        let b5 = buy.iter().find(|r| r.horizon_s == 5).unwrap();
        assert_eq!(b5.mid, dec!(2005));
        assert_eq!(b5.markout_usd, dec!(10));
        assert_eq!(b5.markout_bps, dec!(25));
        // a sell at the same price loses the same amount
        let sell = due_markouts(&pending(Side::Sell), &HashSet::new(), now, &h);
        let s5 = sell.iter().find(|r| r.horizon_s == 5).unwrap();
        assert_eq!(s5.markout_usd, dec!(-10));
        assert_eq!(s5.markout_bps, dec!(-25));
        assert_eq!(b5.ts, t0());
        assert_eq!(b5.fill_id, "f1");
    }

    #[test]
    fn existing_horizons_are_not_recomputed() {
        let h = history_ramp();
        let have: HashSet<i32> = [1, 5].into_iter().collect();
        let rows = due_markouts(&pending(Side::Buy), &have, t0() + Duration::seconds(61), &h);
        assert_eq!(rows.iter().map(|r| r.horizon_s).collect::<Vec<_>>(), vec![30, 60]);
    }

    #[test]
    fn horizons_before_the_history_started_are_skipped_after_a_restart() {
        // Fill happened 100 s before the history begins (process restarted).
        let h = history_ramp();
        let mut f = pending(Side::Buy);
        f.at = t0() - Duration::seconds(100);
        let rows = due_markouts(&f, &HashSet::new(), t0() + Duration::seconds(61), &h);
        assert!(rows.is_empty());
        // 30 s before: only the 60 s horizon lands inside the history.
        f.at = t0() - Duration::seconds(30);
        let rows = due_markouts(&f, &HashSet::new(), t0() + Duration::seconds(61), &h);
        assert_eq!(rows.iter().map(|r| r.horizon_s).collect::<Vec<_>>(), vec![30, 60]);
    }

    #[test]
    fn history_drops_samples_beyond_the_span() {
        let mut h = MidHistory::new();
        h.push(t0(), dec!(1));
        h.push(t0() + Duration::seconds(200), dec!(2));
        assert_eq!(h.mid_at(t0(), 2_000), None);
    }

    #[test]
    fn order_mids_remember_and_evict_the_oldest() {
        let m = OrderMids::new();
        m.insert("a", dec!(1));
        assert_eq!(m.get("a"), Some(dec!(1)));
        assert_eq!(m.get("zzz"), None);
        for i in 0..=ORDER_MIDS_CAP {
            m.insert(&format!("o{i}"), dec!(2));
        }
        assert_eq!(m.get("a"), None);
        assert_eq!(m.get(&format!("o{ORDER_MIDS_CAP}")), Some(dec!(2)));
    }

    #[test]
    fn agg_mid_averages_fresh_venues_and_ignores_stale_ones() {
        let agg = AggMid::new();
        let now = t0();
        assert_eq!(agg.now_mid(now), None);
        agg.update(Venue::Binance, dec!(2000), now);
        agg.update(Venue::Coinbase, dec!(2002), now);
        agg.update(Venue::Kraken, dec!(3000), now - Duration::seconds(30));
        assert_eq!(agg.now_mid(now), Some(dec!(2001)));
    }

    #[test]
    fn arrival_times_are_remembered_per_fill() {
        let agg = AggMid::new();
        agg.note_arrival("f1", t0());
        assert_eq!(agg.arrival("f1"), Some(t0()));
        assert_eq!(agg.arrival("nope"), None);
    }

    #[test]
    fn stamp_mids_carries_the_order_mid_and_takes_the_current_one() {
        let (bus, _rx, _prx) = Bus::new();
        bus.order_mids.insert("ord-1", dec!(1999.5));
        bus.agg_mid.update(Venue::Binance, dec!(2000), Utc::now());
        let fill = Fill {
            fill_id: "f1".into(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(1),
            price: dec!(1999),
            fee: dec!(0),
            pnl: None,
            order_id: "ord-1".into(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        };
        let out = stamp_mids(&bus, fill);
        assert_eq!(out.mid_at_quote, Some(dec!(1999.5)));
        assert_eq!(out.mid_at_fill, Some(dec!(2000)));
        assert!(bus.agg_mid.arrival("f1").is_some());
    }

    #[test]
    fn stamp_mids_leaves_unknowns_empty() {
        let (bus, _rx, _prx) = Bus::new();
        let fill = Fill {
            fill_id: "f2".into(),
            venue: Venue::Kraken,
            side: Side::Sell,
            size: dec!(1),
            price: dec!(2001),
            fee: dec!(0),
            pnl: None,
            order_id: "unknown".into(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        };
        let out = stamp_mids(&bus, fill);
        assert_eq!(out.mid_at_quote, None);
        assert_eq!(out.mid_at_fill, None);
    }
}
