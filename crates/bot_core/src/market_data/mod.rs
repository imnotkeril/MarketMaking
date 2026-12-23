//! Market Data Manager (§5.1, §7): maintains WebSocket connections to all
//! three venues, aggregates L2 orderbooks, maintains the rolling trade tape,
//! and detects stale data.
//!
//! Each venue feed ([`binance`], [`coinbase`], [`kraken`]) is a standalone
//! `tokio` task that:
//! - connects via public WS (`tokio-tungstenite`),
//! - parses venue-native messages into [`shared_core::types::Orderbook`] /
//!   [`shared_core::types::Trade`],
//! - publishes onto `bus.orderbook_tx` / `bus.trade_tx`,
//! - reconnects with exponential backoff on error (§7.3),
//! - on (re)connect, fetches a REST snapshot to (re)seed the book before
//!   resuming incremental updates.
//!
//! [`aggregator`] merges the per-venue books into a cross-venue view (used
//! by the dashboard's aggregated orderbook panel). [`orderbook_store`] and
//! [`tape_store`] are the in-memory stores backing staleness detection and
//! the trade tape.

pub mod aggregator;
pub mod binance;
pub mod clock;
pub mod coinbase;
pub mod fresh_mids;
pub mod kraken;
pub mod orderbook_store;
pub mod tape_store;

use std::time::Duration;

use chrono::Utc;
use shared_core::types::{Alert, AlertKind, AlertSeverity, Venue};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tracing::{error, warn};

use crate::bus::Bus;
use crate::config::ReconnectConfig;

pub use aggregator::{aggregate_orderbooks, AggregatedLevel, AggregatedOrderbook};
pub use clock::ClockOffsetEstimator;
pub use fresh_mids::FreshMids;
pub use orderbook_store::OrderbookStore;
pub use tape_store::TapeStore;

/// Time a spot feed's websocket has to connect, as long as a REST snapshot has.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Connects a spot feed's websocket; one not open after `timeout` is a failed attempt.
async fn connect_ws(url: &str, timeout: Duration) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, String> {
    match tokio::time::timeout(timeout, tokio_tungstenite::connect_async(url)).await {
        Ok(Ok((stream, _))) => Ok(stream),
        Ok(Err(e)) => Err(format!("connect: {e}")),
        Err(_) => Err(format!("connect: not open after {}s", timeout.as_secs())),
    }
}

/// Computes the exponential backoff delay for reconnect `attempt` (1-indexed)
/// per §7.3: `wait = min(initial_backoff_secs * 2^(attempt-1), max_backoff_secs)`.
///
/// ```text
/// attempt 1: initial_backoff_secs (default 1s)
/// attempt 2: 2s
/// attempt 3: 4s
/// attempt 4: 8s
/// attempt 5: 16s
/// attempt N: min(2^(N-1), max_backoff_secs)
/// ```
#[must_use]
pub fn backoff_delay(attempt: u32, cfg: &ReconnectConfig) -> Duration {
    let attempt = attempt.max(1);
    let exp = 2u64.saturating_pow(attempt - 1);
    let secs = cfg.initial_backoff_secs.saturating_mul(exp);
    Duration::from_secs(secs.min(cfg.max_backoff_secs))
}

/// Emits the appropriate alert when a venue feed has been disconnected for
/// `attempt` reconnect attempts (§7.3):
/// - After `degraded_after_attempts`: `Warning` / degraded.
/// - After `down_after_attempts`: `Error` / down (routing should avoid this
///   venue — handled by the router's venue-health view of `alert_tx`/
///   `health_tx`, not by this function directly).
pub fn alert_on_reconnect_attempt(bus: &Bus, venue: Venue, attempt: u32, cfg: &ReconnectConfig, err: &str) {
    if attempt == cfg.down_after_attempts {
        error!(venue = %venue, attempt, err, "venue feed down after repeated reconnect failures");
        let alert = Alert {
            severity: AlertSeverity::Error,
            kind: AlertKind::VenueError,
            venue: Some(venue),
            message: format!("{venue} market data feed down after {attempt} reconnect attempts: {err}"),
            timestamp: Utc::now(),
        };
        let _ = bus.alert_tx.send(alert);
    } else if attempt == cfg.degraded_after_attempts {
        warn!(venue = %venue, attempt, err, "venue feed degraded after repeated reconnect failures");
        let alert = Alert {
            severity: AlertSeverity::Warning,
            kind: AlertKind::VenueError,
            venue: Some(venue),
            message: format!("{venue} market data feed degraded after {attempt} reconnect attempts: {err}"),
            timestamp: Utc::now(),
        };
        let _ = bus.alert_tx.send(alert);
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    fn cfg() -> ReconnectConfig {
        ReconnectConfig {
            initial_backoff_secs: 1,
            max_backoff_secs: 60,
            degraded_after_attempts: 5,
            down_after_attempts: 10,
        }
    }

    #[test]
    fn backoff_follows_exponential_sequence() {
        let c = cfg();
        assert_eq!(backoff_delay(1, &c), Duration::from_secs(1));
        assert_eq!(backoff_delay(2, &c), Duration::from_secs(2));
        assert_eq!(backoff_delay(3, &c), Duration::from_secs(4));
        assert_eq!(backoff_delay(4, &c), Duration::from_secs(8));
        assert_eq!(backoff_delay(5, &c), Duration::from_secs(16));
    }

    #[test]
    fn backoff_caps_at_max() {
        let c = cfg();
        assert_eq!(backoff_delay(10, &c), Duration::from_mins(1));
        assert_eq!(backoff_delay(20, &c), Duration::from_mins(1));
    }
}
