//! Live exchange clients (§7) — real REST order entry + signed user-data WS
//! fill streams, behind the `live` Cargo feature.
//!
//! Each client ([`binance::BinanceLiveClient`], [`coinbase::CoinbaseLiveClient`],
//! [`kraken::KrakenLiveClient`]) implements the same [`super::VenueClient`]
//! trait as [`super::paper::PaperVenueClient`], so the Order Router / Risk /
//! Quoting layers are unaware which one they hold (ADR-001). Market data
//! (orderbook + tape) is still sourced from `MarketDataManager`'s broadcast
//! streams — these clients re-subscribe to them exactly like the paper client;
//! they add only the *private* surface: authenticated order entry and the
//! user-data fill stream.
//!
//! ## Safety
//! These place **real orders with real funds**. They are off by default; the
//! bot only constructs them when `run_mode: live` is configured AND valid
//! per-venue API credentials are supplied (see `bot_core` wiring). All order
//! entry is `post_only` (§5.5) — a maker-only quote is rejected by the venue
//! rather than crossing the spread.

use std::sync::atomic::{AtomicU64, Ordering};

pub mod rate_limit;
pub mod signing;

pub mod binance;
pub mod coinbase;
pub mod kraken;

pub use binance::BinanceLiveClient;
pub use coinbase::CoinbaseLiveClient;
pub use kraken::KrakenLiveClient;
pub use rate_limit::RateLimiter;

/// Per-venue API credentials, loaded from environment / secrets (never from
/// `config.yaml`). `api_passphrase` is only used by venues that require it
/// (Coinbase legacy keys); `None` for Binance/Kraken.
#[derive(Clone)]
pub struct LiveCredentials {
    pub api_key: String,
    pub api_secret: String,
    pub api_passphrase: Option<String>,
}

impl LiveCredentials {
    #[must_use]
    pub fn new(api_key: String, api_secret: String) -> Self {
        Self {
            api_key,
            api_secret,
            api_passphrase: None,
        }
    }

    #[must_use]
    pub fn with_passphrase(mut self, passphrase: impl Into<String>) -> Self {
        self.api_passphrase = Some(passphrase.into());
        self
    }
}

// Deliberately no `Debug` derive on `LiveCredentials` — secrets must never
// land in logs.
impl std::fmt::Debug for LiveCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveCredentials")
            .field("api_key", &"<redacted>")
            .field("api_secret", &"<redacted>")
            .field("api_passphrase", &self.api_passphrase.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Rolling-average latency tracker for `VenueClient::latency_p50_ms` (§5.5 —
/// a venue is paused if its rolling p50 placement/cancel latency exceeds
/// 200ms). Lock-free; safe to share behind an `Arc`.
///
/// MVP approximates p50 with a running mean of measured round-trip latencies
/// (same simplification documented for the paper client). The mean is a sound
/// pause trigger here because the §5.5 threshold is a coarse health gate, not
/// a billing-grade percentile.
#[derive(Debug, Default)]
pub struct LatencyTracker {
    sum_ms: AtomicU64,
    count: AtomicU64,
}

impl LatencyTracker {
    /// Records one measured latency sample, in milliseconds.
    pub fn record(&self, latency_ms: u64) {
        self.sum_ms.fetch_add(latency_ms, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    /// Current rolling-mean latency in milliseconds (`0.0` before any sample).
    #[must_use]
    pub fn p50_ms(&self) -> f64 {
        let count = self.count.load(Ordering::Relaxed);
        if count == 0 {
            return 0.0;
        }
        let sum = self.sum_ms.load(Ordering::Relaxed);
        #[allow(clippy::cast_precision_loss)]
        let mean = sum as f64 / count as f64;
        mean
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn latency_tracker_means_samples() {
        let t = LatencyTracker::default();
        assert!((t.p50_ms() - 0.0).abs() < f64::EPSILON);
        t.record(10);
        t.record(20);
        assert!((t.p50_ms() - 15.0).abs() < f64::EPSILON);
    }

    #[test]
    fn credentials_debug_redacts_secrets() {
        // Sentinels chosen so they are not substrings of the struct field
        // names (e.g. "phrase" would collide with `api_passphrase`).
        let creds = LiveCredentials::new("KEYVAL123".into(), "SECRETVAL456".into())
            .with_passphrase("PASSVAL789");
        let shown = format!("{creds:?}");
        assert!(!shown.contains("SECRETVAL456"));
        assert!(!shown.contains("KEYVAL123"));
        assert!(!shown.contains("PASSVAL789"));
    }
}
