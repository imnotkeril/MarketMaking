//! F3-39: a book that goes stale (or a mid that diverges) again and again must
//! not flood the log, while the actions stay one cancel and one alert per
//! episode. One test only: it installs a log subscriber for its thread, and a
//! second test in this binary could cache the call sites as disabled.

use std::io::Write;
use std::sync::{Arc, Mutex};

use bot_core::quoting::{QuoteAction, QuotingConfigValues, QuotingCore, QuotingEngineConfig};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::types::{Level, OrderCmd, Orderbook, RunMode, Venue};
use uuid::Uuid;

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    /// The lines written since the last call.
    fn take(&self) -> Vec<String> {
        let bytes = std::mem::take(&mut *self.0.lock().unwrap());
        String::from_utf8(bytes).unwrap().lines().map(str::to_owned).collect()
    }
}

fn at(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_780_000_000_000 + ms).unwrap()
}

fn core() -> QuotingCore {
    let cfg = QuotingEngineConfig {
        quoting: QuotingConfigValues {
            cycle_interval_ms: 500,
            base_spread_bps: dec!(10),
            max_skew_bps: dec!(25),
            quote_notional_pct: dec!(0.02),
            requote_threshold_bps: dec!(1),
            max_quote_life_ms: 30_000,
        },
        capital_usd: dec!(10000),
        max_position_pct: dec!(0.40),
        stale_threshold_ms: 500,
    };
    let mut n = 0_u128;
    QuotingCore::new(cfg, at(0), move || {
        n += 1;
        Uuid::from_u128(n)
    })
}

fn book(venue: Venue, mid: Decimal, ms: i64) -> Orderbook {
    Orderbook {
        venue,
        bids: vec![Level::new(mid - dec!(0.5), dec!(1))],
        asks: vec![Level::new(mid + dec!(0.5), dec!(1))],
        timestamp: at(ms),
        sequence: 1,
    }
}

/// The cancels and alerts of one cycle.
fn cycle(core: &mut QuotingCore, ms: i64) -> Vec<String> {
    let mut out = Vec::new();
    core.on_cycle(RunMode::Running, at(ms), &mut out);
    out.iter()
        .filter_map(|a| match a {
            QuoteAction::Order(OrderCmd::CancelAllVenue(v)) => Some(format!("cancel {v:?}")),
            QuoteAction::Alert(a) => Some(format!("alert {} {}", a.timestamp.timestamp_millis(), a.message)),
            _ => None,
        })
        .collect()
}

#[test]
fn should_bound_the_log_lines_and_keep_the_actions_of_every_episode() {
    let log = Log::default();
    let sink = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(move || sink.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        stale_episodes(&log);
        divergence_episodes(&log);
    });
}

fn stale_episodes(log: &Log) {
    let mut c = core();
    log.take();
    // One short stale episode a second for a minute and one more.
    for i in 0..=60_i64 {
        let ms = i * 1_000;
        c.on_orderbook(book(Venue::Binance, dec!(2000), ms));
        cycle(&mut c, ms);
        let alert = format!(
            "alert {} orderbook data stale (600ms), quoting paused for Binance",
            at(ms + 600).timestamp_millis()
        );
        assert_eq!(
            cycle(&mut c, ms + 600),
            ["cancel Binance", alert.as_str(), "cancel Coinbase", "cancel Kraken"],
            "episode {i}"
        );
    }
    let lines = log.take();
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert!(lines[0].contains("WARN") && lines[0].contains("episodes=1 max_age_ms=600"), "{lines:#?}");
    assert!(lines[1].contains("WARN") && lines[1].contains("episodes=60 max_age_ms=600"), "{lines:#?}");

    // The last episode goes on: told once when it has lasted, without an alert.
    for ms in (61_100..=70_100).step_by(500) {
        assert_eq!(cycle(&mut c, ms), ["cancel Binance", "cancel Coinbase", "cancel Kraken"]);
    }
    let lines = log.take();
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains("stale for over 5 s") && lines[0].contains("age_ms=5100"), "{lines:#?}");
}

fn divergence_episodes(log: &Log) {
    let mut c = core().with_max_venue_divergence_bps(dec!(25));
    log.take();
    let mut alerts = 0;
    // Kraken jumps away and back once a second.
    for i in 0..60_i64 {
        let ms = i * 1_000;
        for (venue, mid) in [(Venue::Binance, dec!(2000)), (Venue::Kraken, dec!(2100))] {
            c.on_orderbook(book(venue, mid, ms));
        }
        alerts += cycle(&mut c, ms).iter().filter(|a| a.starts_with("alert")).count();
        for venue in [Venue::Binance, Venue::Kraken] {
            c.on_orderbook(book(venue, dec!(2000), ms + 400));
        }
        cycle(&mut c, ms + 400);
    }
    // Both venues diverge from each other: one alert each per episode, as before.
    assert_eq!(alerts, 120);
    let lines = log.take();
    // Per venue: one WARN and the line that says that episode is over.
    assert_eq!(lines.iter().filter(|l| l.contains("WARN")).count(), 2, "{lines:#?}");
    assert_eq!(lines.iter().filter(|l| l.contains("back in line")).count(), 2, "{lines:#?}");
}
