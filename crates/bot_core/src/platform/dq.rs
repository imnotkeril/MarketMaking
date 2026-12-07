//! Data-quality view of the recorded streams: per (venue, stream) rows per
//! minute, last event age (host receive time, never exchange time), gap
//! count and last gap reason; per venue the last clock offset. Feeds the
//! `/api/pf/streams` matrix (F1-07).

use std::collections::BTreeMap;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::Serialize;
use shared_core::market::{MdEvent, MdPayload};

/// Health of one (venue, stream).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StreamHealth {
    pub venue: String,
    pub stream: String,
    /// Events in the last full minute (the current one while the first
    /// minute is still running).
    pub rows_per_min: u64,
    /// Seconds since the last event, by host receive time.
    pub last_age_s: Option<f64>,
    pub gaps: u64,
    pub last_gap: Option<String>,
    pub clock_offset_ms: Option<i64>,
}

#[derive(Debug, Default, Clone)]
struct Cell {
    minute: i64,
    this_minute: u64,
    last_minute: Option<u64>,
    last_local: Option<DateTime<Utc>>,
    gaps: u64,
    last_gap: Option<String>,
}

impl Cell {
    fn roll(&mut self, minute: i64) {
        if minute != self.minute {
            // A skipped minute had zero rows.
            self.last_minute = Some(if minute == self.minute + 1 { self.this_minute } else { 0 });
            self.this_minute = 0;
            self.minute = minute;
        }
    }
}

/// Thread-safe DQ accumulator.
#[derive(Debug, Default)]
pub struct Dq {
    cells: Mutex<BTreeMap<(String, String), Cell>>,
    clocks: Mutex<BTreeMap<String, i64>>,
}

impl Dq {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts one event (before sampling: this is what the venue delivered).
    pub fn observe(&self, ev: &MdEvent) {
        let venue = ev.instrument.venue.as_str().to_string();
        let minute = ev.ts_local.timestamp().div_euclid(60);
        let mut cells = self.cells.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let MdPayload::Gap(g) = &ev.payload {
            let c = cells.entry((venue, g.stream.as_str().to_string())).or_insert_with(|| Cell { minute, ..Cell::default() });
            c.gaps += 1;
            c.last_gap = Some(g.reason.clone());
        } else if let Some(stream) = ev.stream() {
            let c = cells.entry((venue, stream.as_str().to_string())).or_insert_with(|| Cell { minute, ..Cell::default() });
            c.roll(minute);
            c.this_minute += 1;
            c.last_local = Some(ev.ts_local);
        }
    }

    pub fn record_clock(&self, venue: &str, offset_ms: i64) {
        self.clocks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(venue.to_string(), offset_ms);
    }

    /// Matrix sorted by venue, stream.
    pub fn snapshot(&self, now: DateTime<Utc>) -> Vec<StreamHealth> {
        let clocks = self.clocks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut cells = self.cells.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let minute = now.timestamp().div_euclid(60);
        cells
            .iter_mut()
            .map(|((venue, stream), c)| {
                c.roll(minute);
                StreamHealth {
                    venue: venue.clone(),
                    stream: stream.clone(),
                    rows_per_min: c.last_minute.unwrap_or(c.this_minute),
                    last_age_s: c.last_local.map(|t| (now - t).num_milliseconds() as f64 / 1000.0),
                    gaps: c.gaps,
                    last_gap: c.last_gap.clone(),
                    clock_offset_ms: clocks.get(venue).copied(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::{InstrumentId, Mark, Stream, StreamGap};

    fn ev(sec: i64, payload: MdPayload) -> MdEvent {
        let t = DateTime::from_timestamp(1_800_000_000 + sec, 0).unwrap();
        let instrument: InstrumentId = "okx_swap:BTC-USDT-SWAP:perp".parse().unwrap();
        MdEvent { instrument, ts_exchange: t, ts_local: t, payload }
    }

    fn mark(sec: i64) -> MdEvent {
        ev(sec, MdPayload::Mark(Mark { mark: dec!(1), index: None }))
    }

    #[test]
    fn should_report_rows_of_the_last_full_minute_and_age() {
        let dq = Dq::new();
        // 1_800_000_000 is minute-aligned + 0 s.
        for s in [0, 10, 20] {
            dq.observe(&mark(s));
        }
        let now = DateTime::from_timestamp(1_800_000_030, 0).unwrap();
        assert_eq!(dq.snapshot(now)[0].rows_per_min, 3);
        dq.observe(&mark(65));
        let now = DateTime::from_timestamp(1_800_000_070, 0).unwrap();
        let h = &dq.snapshot(now)[0];
        assert_eq!((h.rows_per_min, h.last_age_s), (3, Some(5.0)));
        // Two quiet minutes later the stream reports 0.
        let now = DateTime::from_timestamp(1_800_000_200, 0).unwrap();
        assert_eq!(dq.snapshot(now)[0].rows_per_min, 0);
    }

    #[test]
    fn should_count_gaps_per_stream_and_attach_clock() {
        let dq = Dq::new();
        dq.observe(&ev(0, MdPayload::Gap(StreamGap { stream: Stream::Book, reason: "reconnect: stale".into() })));
        dq.record_clock("okx_swap", 4475);
        let h = &dq.snapshot(DateTime::from_timestamp(1_800_000_001, 0).unwrap())[0];
        assert_eq!((h.stream.as_str(), h.gaps, h.last_gap.as_deref()), ("book", 1, Some("reconnect: stale")));
        assert_eq!((h.rows_per_min, h.clock_offset_ms), (0, Some(4475)));
    }
}
