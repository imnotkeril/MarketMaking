//! Latency of the order path (F3-31): for every market event whose step sends
//! orders, the host measures on its monotonic clock
//! - `queue`: the feed received the event -> the instance starts its step,
//! - `decide`: the step (runtime and strategy) -> the orders are decided,
//! - `send`: screening, write-ahead and storage of the step -> the paper venue
//!   has the orders (`resume_screened` returned),
//!
//! and `total`, receive -> send. Every [`REPORT_SECS`] it reports p50 / p99 /
//! max of the window as the event `latency` of the instance and in the log.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};

/// Length of one report window.
pub const REPORT_SECS: i64 = 60;
/// Samples kept per window; more than that are counted, not kept.
const MAX_SAMPLES: usize = 100_000;

/// The four segments of one step, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub queue: i64,
    pub decide: i64,
    pub send: i64,
}

impl Sample {
    /// From the four stamps of a step.
    #[must_use]
    pub fn new(received: DateTime<Utc>, started: DateTime<Utc>, decided: DateTime<Utc>, sent: DateTime<Utc>) -> Self {
        let us = |a: DateTime<Utc>, b: DateTime<Utc>| (b - a).num_microseconds().unwrap_or(i64::MAX).max(0);
        Self { queue: us(received, started), decide: us(started, decided), send: us(decided, sent) }
    }

    const fn total(&self) -> i64 {
        self.queue.saturating_add(self.decide).saturating_add(self.send)
    }
}

/// Samples of the current window.
#[derive(Debug, Default)]
pub struct Latency {
    samples: Vec<Sample>,
    dropped: u64,
    since: Option<DateTime<Utc>>,
}

/// p50 / p99 / max of `values` (sorted in place), microseconds.
fn summary(values: &mut [i64]) -> Value {
    values.sort_unstable();
    let at = |q: usize| values.get((values.len().saturating_sub(1) * q).div_ceil(100)).copied().unwrap_or(0);
    json!({ "p50": at(50), "p99": at(99), "max": values.last().copied().unwrap_or(0) })
}

impl Latency {
    pub fn record(&mut self, sample: Sample, now: DateTime<Utc>) {
        self.since.get_or_insert(now);
        if self.samples.len() < MAX_SAMPLES {
            self.samples.push(sample);
        } else {
            self.dropped += 1;
        }
    }

    /// The report of the window once it is [`REPORT_SECS`] old, then a new
    /// window; `None` before, or without samples.
    pub fn report(&mut self, now: DateTime<Utc>) -> Option<Value> {
        let since = self.since?;
        if now - since < Duration::seconds(REPORT_SECS) {
            return None;
        }
        Some(self.take(now))
    }

    /// The report of whatever the window holds (at the stop).
    pub fn take(&mut self, now: DateTime<Utc>) -> Value {
        let samples = std::mem::take(&mut self.samples);
        let secs = self.since.take().map_or(0, |s| (now - s).num_seconds());
        let column = |f: fn(&Sample) -> i64| summary(&mut samples.iter().map(f).collect::<Vec<_>>());
        json!({
            "unit": "us",
            "window_s": secs,
            "steps": samples.len() as u64 + std::mem::take(&mut self.dropped),
            "queue": column(|s| s.queue),
            "decide": column(|s| s.decide),
            "send": column(|s| s.send),
            "total": column(Sample::total),
        })
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty() && self.dropped == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::milliseconds(ms)
    }

    #[test]
    fn should_split_a_step_into_its_segments() {
        let s = Sample::new(at(0), at(2), at(3), at(10));
        assert_eq!((s.queue, s.decide, s.send, s.total()), (2_000, 1_000, 7_000, 10_000));
        assert_eq!(Sample::new(at(5), at(2), at(2), at(2)).queue, 0, "a clock that went back counts as zero");
    }

    #[test]
    fn should_report_percentiles_once_per_window() {
        let mut l = Latency::default();
        assert!(l.report(at(0)).is_none(), "no samples, no report");
        for i in 1..=100 {
            l.record(Sample { queue: i, decide: 2 * i, send: 0 }, at(i));
        }
        assert!(l.report(at(59_000)).is_none(), "the window is not over");
        let r = l.report(at(60_001)).unwrap();
        assert_eq!(r["steps"], 100);
        assert_eq!((r["queue"]["p50"].as_i64(), r["queue"]["p99"].as_i64(), r["queue"]["max"].as_i64()), (Some(51), Some(100), Some(100)));
        assert_eq!(r["total"]["p50"], 153);
        assert!(l.is_empty() && l.report(at(200_000)).is_none(), "a new window starts empty");
    }
}
