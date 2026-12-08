//! Per-venue exchange clock offset (`exchange - host`, ms).
//!
//! Measured from the venue's `/time` endpoint with the round-trip midpoint:
//! `offset = server - (sent + received) / 2`. The host clock is known to drift
//! seconds behind exchanges (known trap), so events carry the venue's own
//! timestamp and the offset is used only where a venue sends none.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use chrono::{DateTime, Duration, Utc};

/// Last measured clock offset of one venue. Lock-free; shared by all of a
/// connector's tasks.
#[derive(Debug, Default)]
pub struct ClockOffset {
    offset_ms: AtomicI64,
    known: AtomicBool,
}

impl ClockOffset {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores a new measurement and returns the offset.
    pub fn record(&self, sent: DateTime<Utc>, server: DateTime<Utc>, received: DateTime<Utc>) -> i64 {
        let offset = offset_from_round_trip(sent, server, received);
        self.offset_ms.store(offset, Ordering::Relaxed);
        self.known.store(true, Ordering::Release);
        offset
    }

    /// `exchange - host` in ms, once measured.
    pub fn get(&self) -> Option<i64> {
        self.known.load(Ordering::Acquire).then(|| self.offset_ms.load(Ordering::Relaxed))
    }

    /// Host time translated to the exchange clock (unchanged until measured).
    pub fn exchange_time(&self, local: DateTime<Utc>) -> DateTime<Utc> {
        local + Duration::milliseconds(self.get().unwrap_or(0))
    }
}

/// `server - midpoint(sent, received)` in ms.
#[must_use]
pub fn offset_from_round_trip(sent: DateTime<Utc>, server: DateTime<Utc>, received: DateTime<Utc>) -> i64 {
    let mid = sent.timestamp_millis() + (received - sent).num_milliseconds() / 2;
    server.timestamp_millis() - mid
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(ms).unwrap()
    }

    #[test]
    fn should_use_round_trip_midpoint() {
        // Sent at 1000, answered at 1200 local; server said 3900 -> host 2.8 s behind.
        assert_eq!(offset_from_round_trip(t(1000), t(3900), t(1200)), 2800);
        assert_eq!(offset_from_round_trip(t(5000), t(4000), t(5000)), -1000);
    }

    #[test]
    fn should_be_unknown_until_recorded_then_shift_local_time() {
        let c = ClockOffset::new();
        assert_eq!(c.get(), None);
        assert_eq!(c.exchange_time(t(10_000)), t(10_000));
        assert_eq!(c.record(t(1000), t(3900), t(1200)), 2800);
        assert_eq!(c.get(), Some(2800));
        assert_eq!(c.exchange_time(t(10_000)), t(12_800));
    }
}
