//! Binance market data feed (§5.1, §7).
//!
//! Maintains a FULL local order book via Binance's diff-depth stream
//! `wss://stream.binance.com:9443/stream?streams=<symbol>@trade/<symbol>@depth@100ms`,
//! seeded by the REST snapshot (`/api/v3/depth?limit=1000`) and kept in sync by
//! the standard "manage a local order book" algorithm (sequence numbers `U`/`u`).
//! This gives hundreds of price levels (needed for the dashboard liquidity
//! heatmap) instead of the old top-20 partial stream. On any sequence gap the
//! feed returns an error so the outer reconnect loop re-snapshots and resyncs.
//! The same goes for a socket that stays open without a depth diff.
//! The snapshot pays from the spot REST budget of the process
//! ([`rest_budget::spot`]). While that is spent or the venue has us on hold
//! (429 / 418 / 403) the socket stays, trades go on and the snapshot waits.
//! Publishes [`Orderbook`] (top [`PUBLISH_DEPTH`] levels) / [`Trade`] onto the bus.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::types::{Alert, AlertKind, AlertSeverity, Level, Orderbook, Side, Trade, Venue};
use tokio::time::{timeout_at, Instant};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use super::{alert_on_reconnect_attempt, backoff_delay, connect_ws, CONNECT_TIMEOUT};
use crate::bus::Bus;
use crate::config::ReconnectConfig;
use crate::platform::terminal::rest_budget::{self, weight, Hold, VenueBudget};

const WS_BASE: &str = "wss://stream.binance.com:9443/stream";
const REST_BASE: &str = "https://api.binance.com/api/v3/depth";

/// REST snapshot depth — the deepest partial Binance serves in one call is 5000;
/// 1000 levels is ample for the heatmap while keeping the payload modest.
const SNAPSHOT_LIMIT: usize = 1000;
/// How many levels per side to publish on the bus. Deep enough for the heatmap
/// to show resting walls far from mid, bounded so the broadcast stays cheap.
const PUBLISH_DEPTH: usize = 200;
/// Newest diffs kept while the snapshot waits (10 s at 100 ms): it may be a little older than the stream.
const MAX_WAITING: usize = 100;
/// A hold at least this long raises an alert, as the reconnects of about this long did.
const ALERT_HOLD: Duration = Duration::from_secs(30);
/// A snapshot request not answered in this time ends the session, so that the next one asks again.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(10);

/// The waits of the feed; tests shorten them.
#[derive(Debug, Clone, Copy)]
struct Timeouts {
    connect: Duration,
    stale: Duration,
    snapshot: Duration,
}

/// `stale`: Binance sends a depth diff only when the book changed, on a traded symbol many times a second, so
/// 30 s without one is a dead socket or a stopped stream.
const TIMEOUTS: Timeouts =
    Timeouts { connect: CONNECT_TIMEOUT, stale: Duration::from_secs(30), snapshot: SNAPSHOT_TIMEOUT };

/// Runs the Binance market data feed task until `bus.is_shutdown()`.
///
/// `symbol` is the Binance-native symbol (e.g. `"ETHUSDC"`); it is lowercased
/// for the WS stream names and uppercased for the REST snapshot.
pub async fn run(bus: Bus, symbol: String, depth: usize, reconnect_cfg: ReconnectConfig) {
    // `depth` (config orderbook_depth) is the partial-stream depth used by the
    // other venues; Binance now maintains a full book, so it's ignored here.
    let _ = depth;
    let budget = rest_budget::spot();
    run_at(bus, symbol, reconnect_cfg, WS_BASE, REST_BASE, &budget, TIMEOUTS).await;
}

/// [`run`] against the given venue.
async fn run_at(
    bus: Bus,
    symbol: String,
    reconnect_cfg: ReconnectConfig,
    ws_base: &str,
    rest_base: &str,
    budget: &VenueBudget,
    timeouts: Timeouts,
) {
    let mut attempt: u32 = 0;

    loop {
        if bus.is_shutdown() {
            return;
        }

        let mut synced = false;
        let outcome = session(&bus, &symbol, ws_base, rest_base, budget, timeouts, &mut synced).await;
        // Only disconnects in a row count towards "down". The REST book alone is no sign of a
        // working feed: the stream has to have continued it.
        if synced {
            attempt = 0;
        }
        match outcome {
            Ok(()) => {
                attempt = 0;
                info!(venue = %Venue::Binance, "stream ended, reconnecting");
            }
            Err(err) => {
                attempt = attempt.saturating_add(1);
                warn!(venue = %Venue::Binance, attempt, error = %err, "feed error, reconnecting");
                alert_on_reconnect_attempt(&bus, Venue::Binance, attempt, &reconnect_cfg, &err);
            }
        }

        if bus.is_shutdown() {
            return;
        }
        let delay = backoff_delay(attempt.max(1), &reconnect_cfg);
        tokio::time::sleep(delay).await;
    }
}

/// A locally-maintained full order book (price -> aggregate size per side).
struct LocalBook {
    /// Ascending by price; bids are read highest-first via `.rev()`.
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
    last_update_id: u64,
}

impl LocalBook {
    /// Apply one diff-depth event. A zero size removes the level.
    fn apply(&mut self, raw: &RawDiffDepth) {
        for lvl in &raw.bids {
            apply_level(&mut self.bids, lvl);
        }
        for lvl in &raw.asks {
            apply_level(&mut self.asks, lvl);
        }
        self.last_update_id = raw.final_update_id;
    }

    /// Applies the next diff of the stream; `false` = the book already has it. The first one (`synced` not
    /// set yet) must straddle `last_update_id + 1`, every later one must start there.
    fn follow(&mut self, raw: &RawDiffDepth, synced: &mut bool) -> Result<bool, String> {
        if raw.final_update_id <= self.last_update_id {
            return Ok(false);
        }
        let next = self.last_update_id + 1;
        let first = raw.first_update_id;
        if *synced && first != next {
            return Err(format!("sequence gap: expected U={next}, got U={first}"));
        }
        if first > next {
            return Err(format!("missed events after snapshot (U={first} > lastUpdateId+1={next})"));
        }
        self.apply(raw);
        *synced = true;
        Ok(true)
    }

    /// Snapshot the top [`PUBLISH_DEPTH`] levels per side into an `Orderbook`.
    fn to_orderbook(&self) -> Orderbook {
        let bids = self
            .bids
            .iter()
            .rev()
            .take(PUBLISH_DEPTH)
            .map(|(p, q)| Level::new(*p, *q))
            .collect();
        let asks = self
            .asks
            .iter()
            .take(PUBLISH_DEPTH)
            .map(|(p, q)| Level::new(*p, *q))
            .collect();
        Orderbook {
            venue: Venue::Binance,
            bids,
            asks,
            timestamp: Utc::now(),
            sequence: self.last_update_id,
        }
    }
}

fn apply_level(side: &mut BTreeMap<Decimal, Decimal>, pair: &[String; 2]) {
    let Ok(price) = pair[0].parse::<Decimal>() else { return };
    let Ok(size) = pair[1].parse::<Decimal>() else { return };
    if size.is_zero() {
        side.remove(&price);
    } else {
        side.insert(price, size);
    }
}

/// One [`session`] with the production waits.
#[cfg(test)]
pub(crate) async fn run_once(
    bus: &Bus,
    symbol: &str,
    ws_base: &str,
    rest_base: &str,
    budget: &VenueBudget,
) -> Result<(), String> {
    session(bus, symbol, ws_base, rest_base, budget, TIMEOUTS, &mut false).await
}

/// Connects, seeds the book via REST snapshot, then maintains it from the
/// diff-depth stream until the connection closes, errors, or a sequence gap is
/// detected (which is surfaced as an error so the caller re-snapshots), or no
/// depth diff came for `timeouts.stale`. Without
/// room in `budget` the session goes on and asks for the snapshot later.
/// `synced` is set once the stream has continued the snapshot.
async fn session(
    bus: &Bus,
    symbol: &str,
    ws_base: &str,
    rest_base: &str,
    budget: &VenueBudget,
    timeouts: Timeouts,
    synced: &mut bool,
) -> Result<(), String> {
    let sym = symbol.to_lowercase();
    // Diff-depth (full book) + trade. NB: connect BEFORE snapshotting so no diff
    // events are lost between the snapshot and the first stream read (the socket
    // buffers events that arrive while the REST call is in flight).
    let stream_names = format!("{sym}@trade/{sym}@depth@100ms");
    let url = format!("{ws_base}?streams={stream_names}");

    let ws_stream = connect_ws(&url, timeouts.connect).await?;
    info!(venue = %Venue::Binance, %symbol, "connected");

    let (_write, mut read) = ws_stream.split();

    let mut book: Option<LocalBook> = None;
    let mut waiting: VecDeque<RawDiffDepth> = VecDeque::new();
    let mut ask_at = Instant::now();
    let mut reported: Option<Duration> = None;
    // Only a depth diff moves it, also one that waits for the snapshot. Trades and pings do not: with them alone the
    // book is just as blind.
    let mut stale_at = Instant::now() + timeouts.stale;

    loop {
        if book.is_none() && Instant::now() >= ask_at {
            match fetch_snapshot(rest_base, symbol, budget, timeouts.snapshot).await {
                Ok(mut loaded) => {
                    let _ = bus.orderbook_tx.send(loaded.to_orderbook());
                    for raw in waiting.drain(..) {
                        if loaded.follow(&raw, synced)? {
                            let _ = bus.orderbook_tx.send(loaded.to_orderbook());
                        }
                    }
                    book = Some(loaded);
                }
                Err(NoSnapshot::Hold(hold)) => {
                    // Once, and again when a short wait turns into a long one.
                    if reported.is_none_or(|before| before < ALERT_HOLD && hold.wait >= ALERT_HOLD) {
                        report_hold(bus, symbol, &hold);
                        reported = Some(hold.wait);
                    }
                    ask_at = Instant::now() + hold.wait;
                }
                Err(NoSnapshot::Failed(e)) => return Err(e),
            }
        }

        let wake = if book.is_some() { stale_at } else { stale_at.min(ask_at) };
        let msg = match timeout_at(wake, read.next()).await {
            Ok(msg) => msg,
            // Time to ask for the snapshot again.
            Err(_) if Instant::now() < stale_at => continue,
            Err(_) => return Err(format!("stale: no book data for {}s", timeouts.stale.as_secs())),
        };
        let Some(msg) = msg else { return Ok(()) };
        if bus.is_shutdown() {
            return Ok(());
        }

        let msg = msg.map_err(|e| format!("ws read: {e}"))?;
        let text = match msg {
            Message::Text(text) => text,
            Message::Close(frame) => return Err(format!("ws closed: {frame:?}")),
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => continue,
        };

        let envelope: CombinedEnvelope = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                debug!(venue = %Venue::Binance, error = %e, "failed to parse message");
                continue;
            }
        };

        if envelope.stream.ends_with("@trade") {
            if let Ok(raw) = serde_json::from_value::<RawTrade>(envelope.data) {
                let trade = Trade {
                    trade_id: raw.trade_id.to_string(),
                    venue: Venue::Binance,
                    side: if raw.is_buyer_maker { Side::Sell } else { Side::Buy },
                    size: raw.qty,
                    price: raw.price,
                    timestamp: chrono::DateTime::from_timestamp_millis(raw.trade_time)
                        .unwrap_or_else(Utc::now),
                    is_our_fill: false,
                };
                let _ = bus.trade_tx.send(trade);
            }
            continue;
        }

        // diff-depth event
        let raw: RawDiffDepth = match serde_json::from_value(envelope.data) {
            Ok(v) => v,
            Err(e) => {
                debug!(venue = %Venue::Binance, error = %e, "failed to parse depth");
                continue;
            }
        };
        stale_at = Instant::now() + timeouts.stale;

        let Some(book) = &mut book else {
            if waiting.len() == MAX_WAITING {
                waiting.pop_front();
            }
            waiting.push_back(raw);
            continue;
        };
        if book.follow(&raw, synced)? {
            let _ = bus.orderbook_tx.send(book.to_orderbook());
        }
    }
}

/// Logs that the snapshot waits; a long wait is an alert, since no reconnect attempts count up to one.
fn report_hold(bus: &Bus, symbol: &str, hold: &Hold) {
    warn!(venue = %Venue::Binance, %symbol, %hold, "depth snapshot waits");
    if hold.wait >= ALERT_HOLD {
        let _ = bus.alert_tx.send(Alert {
            severity: AlertSeverity::Warning,
            kind: AlertKind::VenueError,
            venue: Some(Venue::Binance),
            message: format!("{} has no {symbol} order book: {hold}", Venue::Binance),
            timestamp: Utc::now(),
        });
    }
}

/// Why there is no snapshot.
enum NoSnapshot {
    /// Not now: the budget is spent or the venue refuses us.
    Hold(Hold),
    Failed(String),
}

impl From<Hold> for NoSnapshot {
    fn from(hold: Hold) -> Self {
        Self::Hold(hold)
    }
}

/// Pays for and fetches the initial REST depth snapshot to seed the local book.
async fn fetch_snapshot(
    rest_base: &str,
    symbol: &str,
    budget: &VenueBudget,
    timeout: Duration,
) -> Result<LocalBook, NoSnapshot> {
    let _pass = budget.live(weight::SPOT_DEPTH_1000)?;
    let url = format!("{rest_base}?symbol={}&limit={SNAPSHOT_LIMIT}", symbol.to_uppercase());
    // The timeout covers the body too.
    let resp = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| NoSnapshot::Failed(format!("rest client: {e}")))?
        .get(&url)
        .send()
        .await
        .map_err(|e| NoSnapshot::Failed(format!("rest snapshot: {e}")))?;
    let status = resp.status();
    budget.observe(status.as_u16(), resp.headers());
    if !status.is_success() {
        budget.check()?;
        return Err(NoSnapshot::Failed(format!("rest snapshot: HTTP {status}")));
    }
    let raw: RestSnapshot = resp.json().await.map_err(|e| NoSnapshot::Failed(format!("rest snapshot decode: {e}")))?;

    let mut bids = BTreeMap::new();
    for lvl in &raw.bids {
        apply_level(&mut bids, lvl);
    }
    let mut asks = BTreeMap::new();
    for lvl in &raw.asks {
        apply_level(&mut asks, lvl);
    }

    Ok(LocalBook {
        bids,
        asks,
        last_update_id: raw.last_update_id,
    })
}

/// Combined-stream envelope: `{"stream": "ethusdc@trade", "data": {...}}`.
#[derive(Debug, Deserialize)]
struct CombinedEnvelope {
    stream: String,
    data: serde_json::Value,
}

/// Binance `<symbol>@trade` payload (subset of fields used).
#[derive(Debug, Deserialize)]
struct RawTrade {
    #[serde(rename = "t")]
    trade_id: u64,
    #[serde(rename = "p")]
    price: Decimal,
    #[serde(rename = "q")]
    qty: Decimal,
    #[serde(rename = "T")]
    trade_time: i64,
    /// `true` if the buyer is the market maker (i.e. the aggressor sold).
    #[serde(rename = "m")]
    is_buyer_maker: bool,
}

/// Binance `<symbol>@depth@100ms` diff payload. `U`/`u` are the first/final
/// update IDs in the event, used to keep the local book in sequence.
#[derive(Debug, Deserialize)]
struct RawDiffDepth {
    #[serde(rename = "U")]
    first_update_id: u64,
    #[serde(rename = "u")]
    final_update_id: u64,
    #[serde(rename = "b")]
    bids: Vec<[String; 2]>,
    #[serde(rename = "a")]
    asks: Vec<[String; 2]>,
}

/// Binance REST `/api/v3/depth` snapshot response.
#[derive(Debug, Deserialize)]
struct RestSnapshot {
    #[serde(rename = "lastUpdateId")]
    last_update_id: u64,
    bids: Vec<[String; 2]>,
    asks: Vec<[String; 2]>,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
pub(super) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use futures_util::SinkExt;
    use rust_decimal_macros::dec;
    use tokio::net::TcpListener;
    use tokio::sync::broadcast;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::platform::terminal::mock_venue::MockVenue;

    /// Time between two diffs of [`stream`].
    const DIFF_EVERY: Duration = Duration::from_millis(25);

    /// A socket that sends each client a trade and then one diff per [`DIFF_EVERY`], ids from 101 on
    /// (the snapshot of [`MockVenue`] is 102). Returns its URL and the number of sessions.
    async fn stream() -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("ws://{}/stream", listener.local_addr().unwrap());
        let sessions = Arc::new(AtomicUsize::new(0));
        let n = sessions.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                n.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                    let trade = r#"{"stream":"btcusdt@trade","data":{"t":7,"p":"100","q":"1","T":1,"m":true}}"#;
                    let mut sent = ws.send(Message::text(trade)).await;
                    for id in 101_u64.. {
                        if sent.is_err() {
                            return;
                        }
                        let diff = format!(
                            r#"{{"stream":"btcusdt@depth@100ms","data":{{"U":{id},"u":{id},"b":[["99","{id}"]],"a":[]}}}}"#
                        );
                        sent = ws.send(Message::text(diff)).await;
                        tokio::time::sleep(DIFF_EVERY).await;
                    }
                });
            }
        });
        (base, sessions)
    }

    /// One session of the feed against `venue` and [`stream`].
    struct Session {
        bus: Bus,
        books: tokio::sync::broadcast::Receiver<Orderbook>,
        sessions: Arc<AtomicUsize>,
        task: JoinHandle<Result<(), String>>,
    }

    impl Drop for Session {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl Session {
        async fn start(venue: &MockVenue, budget: &Arc<VenueBudget>) -> Self {
            let (ws, sessions) = stream().await;
            let (bus, _, _) = Bus::new();
            let books = bus.subscribe_orderbook();
            let (b, rest, budget) = (bus.clone(), format!("{}/api/v3/depth", venue.base), budget.clone());
            let task = tokio::spawn(async move { run_once(&b, "BTCUSDT", &ws, &rest, &budget).await });
            Self { bus, books, sessions, task }
        }

        /// The sequence of the next `n` books.
        async fn sequences(&mut self, n: usize) -> Vec<u64> {
            let mut out = Vec::new();
            while out.len() < n {
                let book = tokio::time::timeout(Duration::from_secs(5), self.books.recv()).await;
                out.push(book.expect("no book within 5 s").unwrap().sequence);
            }
            out
        }
    }

    #[tokio::test]
    async fn should_pay_for_one_snapshot_and_follow_the_stream() {
        let venue = MockVenue::start(1, 1).await;
        let budget = VenueBudget::isolated();
        let mut s = Session::start(&venue, &budget).await;
        assert_eq!(s.sequences(4).await, [102, 103, 104, 105]);
        assert_eq!((venue.requests(), venue.weight(), budget.spent()), (1, 50, 50));
        assert_eq!(s.sessions.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn should_keep_the_socket_until_retry_after_and_stop_the_other_spot_callers() {
        for status in [429, 418] {
            let venue = MockVenue::start(1, 1).await;
            let budget = VenueBudget::isolated();
            venue.refuse_after(0, status, Some("1"));
            let mut s = Session::start(&venue, &budget).await;
            let mut trades = s.bus.subscribe_trades();
            tokio::time::sleep(Duration::from_millis(600)).await;
            assert_eq!(venue.requests(), 1, "{status}: nothing is asked during the pause");
            assert!(budget.poll(weight::TIME).is_err(), "{status}: the refusal counts for every caller");
            assert!(!s.task.is_finished(), "{status}: the session goes on");
            assert!(trades.try_recv().is_ok(), "{status}: trades are not held back");
            venue.recover();
            // The diffs that came during the pause are replayed on the snapshot.
            assert_eq!(s.sequences(20).await, (102..122).collect::<Vec<_>>(), "{status}");
            assert_eq!((venue.requests(), s.sessions.load(Ordering::SeqCst)), (2, 1), "{status}: the same socket");
        }
    }

    #[tokio::test]
    async fn should_ask_nothing_while_the_budget_is_spent() {
        let venue = MockVenue::start(1, 1).await;
        let budget = VenueBudget::isolated();
        while budget.live(50).is_ok() {}
        let mut s = Session::start(&venue, &budget).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!((venue.requests(), s.sessions.load(Ordering::SeqCst)), (0, 1));
        assert!(!s.task.is_finished() && s.books.try_recv().is_err());
    }

    #[tokio::test]
    async fn should_end_the_session_on_any_other_http_error() {
        let venue = MockVenue::start(1, 1).await;
        let budget = VenueBudget::isolated();
        venue.refuse_after(0, 503, None);
        let mut s = Session::start(&venue, &budget).await;
        let end = tokio::time::timeout(Duration::from_secs(5), &mut s.task).await.unwrap().unwrap();
        assert!(end.unwrap_err().contains("HTTP 503"));
        assert!(budget.check().is_ok(), "no pause for the other callers");
    }

    #[tokio::test]
    async fn should_raise_an_alert_when_the_book_stays_away_for_long() {
        for (retry_after, alerts) in [("1", 0), ("3600", 1)] {
            let venue = MockVenue::start(1, 1).await;
            venue.refuse_after(0, 418, Some(retry_after));
            let s = Session::start(&venue, &VenueBudget::isolated()).await;
            let mut rx = s.bus.alert_tx.subscribe();
            tokio::time::sleep(Duration::from_millis(400)).await;
            let got: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            assert_eq!(got.len(), alerts, "Retry-After {retry_after}: {got:?}");
            assert!(got.iter().all(|a| a.venue == Some(Venue::Binance) && a.severity == AlertSeverity::Warning));
            if alerts == 0 {
                venue.refuse_after(0, 418, Some("3600"));
                let late = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await;
                assert!(late.expect("the wait got long").unwrap().message.contains("BTCUSDT"));
            }
        }
    }

    /// A socket that sends every client `frames` and closes. Returns its URL and the number of sessions.
    pub(in crate::market_data) async fn closing_venue(frames: Vec<String>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("ws://{}/stream", listener.local_addr().unwrap());
        let sessions = Arc::new(AtomicUsize::new(0));
        let n = sessions.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                n.fetch_add(1, Ordering::SeqCst);
                let frames = frames.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                    for frame in frames {
                        let _ = ws.send(Message::text(frame)).await;
                    }
                    let _ = ws.close(None).await;
                    // Reads until the client is gone, so that nothing it sent resets the connection.
                    while let Some(Ok(_)) = ws.next().await {}
                });
            }
        });
        (base, sessions)
    }

    /// A socket that sends every client `frames`, one per `every`, and then stays open and silent.
    /// Returns its URL and the number of sessions.
    pub(in crate::market_data) async fn paced_venue(frames: Vec<String>, every: Duration) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("ws://{}/stream", listener.local_addr().unwrap());
        let sessions = Arc::new(AtomicUsize::new(0));
        let n = sessions.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                n.fetch_add(1, Ordering::SeqCst);
                let frames = frames.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                    for frame in frames {
                        if ws.send(Message::text(frame)).await.is_err() {
                            return;
                        }
                        tokio::time::sleep(every).await;
                    }
                    while let Some(Ok(_)) = ws.next().await {}
                });
            }
        });
        (base, sessions)
    }

    /// A venue that takes the TCP connection and never answers the websocket upgrade.
    pub(in crate::market_data) async fn deaf_venue() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("ws://{}/stream", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((s, _)) = listener.accept().await {
                open.push(s);
            }
        });
        base
    }

    /// Reads books up to the one with `sequence`. The limit is for all of them: a feed that is cut and reconnects
    /// goes on publishing, so a limit per book would never end.
    pub(in crate::market_data) async fn books_up_to(books: &mut broadcast::Receiver<Orderbook>, sequence: u64) {
        let all = async { while books.recv().await.unwrap().sequence < sequence {} };
        let got = tokio::time::timeout(Duration::from_secs(10), all).await;
        assert!(got.is_ok(), "book {sequence} did not come in 10 s");
    }

    /// "degraded" and then "down", both for `reason`, and by then the venue has seen reconnects.
    pub(in crate::market_data) async fn assert_goes_down_for(mut alerts: broadcast::Receiver<Alert>, reason: &str) {
        for severity in [AlertSeverity::Warning, AlertSeverity::Error] {
            let alert = tokio::time::timeout(Duration::from_secs(5), alerts.recv()).await;
            let alert = alert.expect("no alert in 5 s").unwrap();
            assert_eq!(alert.severity, severity);
            assert!(alert.message.contains(reason), "{}", alert.message);
        }
    }

    pub(in crate::market_data) fn reconnect(backoff_secs: (u64, u64), alerts_at: (u32, u32)) -> ReconnectConfig {
        ReconnectConfig {
            initial_backoff_secs: backoff_secs.0,
            max_backoff_secs: backoff_secs.1,
            degraded_after_attempts: alerts_at.0,
            down_after_attempts: alerts_at.1,
        }
    }

    /// For [`assert_stays_up`]: a counter that is never reset alerts at the 3rd disconnect.
    pub(in crate::market_data) fn flapping() -> ReconnectConfig {
        reconnect((1, 60), (3, 4))
    }

    /// Five sessions come with the first backoff (4 s in all, 15 s if it doubles) and no alert.
    pub(in crate::market_data) async fn assert_stays_up(sessions: &AtomicUsize, mut alerts: broadcast::Receiver<Alert>) {
        let five = async {
            while sessions.load(Ordering::SeqCst) < 5 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let in_time = tokio::time::timeout(Duration::from_secs(9), five).await;
        assert!(in_time.is_ok(), "only {} sessions in 9 s", sessions.load(Ordering::SeqCst));
        let got: Vec<_> = std::iter::from_fn(|| alerts.try_recv().ok()).collect();
        assert!(got.is_empty(), "{got:?}");
    }

    /// "degraded" and then "down".
    pub(in crate::market_data) async fn assert_goes_down(mut alerts: broadcast::Receiver<Alert>) {
        for severity in [AlertSeverity::Warning, AlertSeverity::Error] {
            let alert = tokio::time::timeout(Duration::from_secs(5), alerts.recv()).await;
            assert_eq!(alert.expect("no alert in 5 s").unwrap().severity, severity);
        }
    }

    /// A trade and diffs 101..=104, of which 103 and 104 continue the snapshot of [`MockVenue`].
    fn frames_with_data() -> Vec<String> {
        (101..=104)
            .map(|id| {
                format!(r#"{{"stream":"btcusdt@depth@100ms","data":{{"U":{id},"u":{id},"b":[["99","1"]],"a":[]}}}}"#)
            })
            .collect()
    }

    /// The feed of `BTCUSDT` against the given venues, as [`run`] starts it.
    fn feed(bus: &Bus, ws: String, rest: String, cfg: ReconnectConfig, timeouts: Timeouts) -> JoinHandle<()> {
        let bus = bus.clone();
        tokio::spawn(async move {
            let budget = VenueBudget::isolated();
            run_at(bus, "BTCUSDT".to_string(), cfg, &ws, &rest, &budget, timeouts).await;
        })
    }

    #[tokio::test]
    async fn should_not_add_up_disconnects_of_sessions_that_delivered_a_book() {
        let venue = MockVenue::start(1, 1).await;
        let (ws, sessions) = closing_venue(frames_with_data()).await;
        let (bus, _, _) = Bus::new();
        let alerts = bus.alert_tx.subscribe();
        let task = feed(&bus, ws, format!("{}/api/v3/depth", venue.base), flapping(), TIMEOUTS);
        assert_stays_up(&sessions, alerts).await;
        task.abort();
    }

    #[tokio::test]
    async fn should_go_down_when_the_stream_never_continues_the_snapshot() {
        // The REST book alone is no sign of a working feed.
        let venue = MockVenue::start(1, 1).await;
        let (ws, _) = closing_venue(Vec::new()).await;
        let (bus, _, _) = Bus::new();
        let alerts = bus.alert_tx.subscribe();
        let cfg = reconnect((0, 0), (5, 10));
        let task = feed(&bus, ws, format!("{}/api/v3/depth", venue.base), cfg, TIMEOUTS);
        assert_goes_down(alerts).await;
        task.abort();
    }

    #[tokio::test]
    async fn should_give_up_a_snapshot_that_never_answers_and_ask_again() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rest = format!("http://{}/api/v3/depth", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let n = requests.clone();
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((s, _)) = listener.accept().await {
                n.fetch_add(1, Ordering::SeqCst);
                open.push(s);
            }
        });
        let (ws, _) = stream().await;
        let (bus, _, _) = Bus::new();
        let task = feed(&bus, ws, rest, reconnect((0, 0), (5, 10)), Timeouts { snapshot: Duration::from_millis(200), ..TIMEOUTS });
        let second = async {
            while requests.load(Ordering::SeqCst) < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let asked_again = tokio::time::timeout(Duration::from_secs(5), second).await;
        task.abort();
        assert!(asked_again.is_ok(), "{} requests in 5 s", requests.load(Ordering::SeqCst));
    }

    const STALE: Duration = Duration::from_millis(600);

    fn impatient() -> Timeouts {
        Timeouts { connect: STALE, stale: STALE, ..TIMEOUTS }
    }

    #[tokio::test]
    async fn should_end_a_silent_session_and_go_down_when_it_repeats() {
        let trade = r#"{"stream":"btcusdt@trade","data":{"t":7,"p":"100","q":"1","T":1,"m":true}}"#;
        // Nothing at all, and trades without a single book diff.
        for chatter in [Vec::new(), vec![trade.to_string(); 100]] {
            let venue = MockVenue::start(1, 1).await;
            let (ws, sessions) = paced_venue(chatter, Duration::from_millis(50)).await;
            let (bus, _, _) = Bus::new();
            let alerts = bus.alert_tx.subscribe();
            let rest = format!("{}/api/v3/depth", venue.base);
            let task = feed(&bus, ws, rest, reconnect((0, 0), (2, 3)), impatient());
            assert_goes_down_for(alerts, "stale").await;
            assert!(sessions.load(Ordering::SeqCst) >= 3);
            task.abort();
        }
    }

    #[tokio::test]
    async fn should_not_hide_a_silent_socket_behind_a_hold() {
        let venue = MockVenue::start(1, 1).await;
        venue.refuse_after(0, 418, Some("3600"));
        let (ws, _) = paced_venue(Vec::new(), Duration::ZERO).await;
        let (bus, _, _) = Bus::new();
        let mut alerts = bus.alert_tx.subscribe();
        let rest = format!("{}/api/v3/depth", venue.base);
        let task = feed(&bus, ws, rest, reconnect((0, 0), (2, 3)), impatient());
        let stale = async {
            loop {
                if alerts.recv().await.unwrap().message.contains("stale") {
                    return;
                }
            }
        };
        let got = tokio::time::timeout(Duration::from_secs(5), stale).await;
        task.abort();
        assert!(got.is_ok(), "no stale session in 5 s");
    }

    #[tokio::test]
    async fn should_not_cut_a_slow_but_living_stream() {
        let venue = MockVenue::start(1, 1).await;
        let diffs: Vec<_> = (101..=110)
            .map(|id| {
                format!(r#"{{"stream":"btcusdt@depth@100ms","data":{{"U":{id},"u":{id},"b":[["99","1"]],"a":[]}}}}"#)
            })
            .collect();
        let (ws, sessions) = paced_venue(diffs, Duration::from_millis(250)).await;
        let (bus, _, _) = Bus::new();
        let mut books = bus.subscribe_orderbook();
        let task = feed(&bus, ws, format!("{}/api/v3/depth", venue.base), flapping(), impatient());
        books_up_to(&mut books, 110).await;
        assert_eq!(sessions.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn should_not_cut_a_living_stream_while_the_snapshot_is_on_hold() {
        let venue = MockVenue::start(1, 1).await;
        venue.refuse_after(0, 418, Some("2"));
        let (ws, sessions) = stream().await;
        let (bus, _, _) = Bus::new();
        let mut books = bus.subscribe_orderbook();
        let task = feed(&bus, ws, format!("{}/api/v3/depth", venue.base), flapping(), impatient());
        tokio::time::sleep(STALE * 2).await;
        assert_eq!((venue.requests(), sessions.load(Ordering::SeqCst)), (1, 1), "still the first session, on hold");
        venue.recover();
        let book = tokio::time::timeout(Duration::from_secs(5), books.recv()).await;
        assert_eq!(book.expect("no book within 5 s").unwrap().sequence, 102);
        assert_eq!(sessions.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn should_give_up_a_connect_that_never_completes() {
        let venue = MockVenue::start(1, 1).await;
        let ws = deaf_venue().await;
        let (bus, _, _) = Bus::new();
        let alerts = bus.alert_tx.subscribe();
        let rest = format!("{}/api/v3/depth", venue.base);
        let task = feed(&bus, ws, rest, reconnect((0, 0), (2, 3)), impatient());
        assert_goes_down_for(alerts, "connect").await;
        task.abort();
    }

    fn pair(p: &str, q: &str) -> [String; 2] {
        [p.to_string(), q.to_string()]
    }

    #[test]
    fn apply_level_inserts_updates_and_removes() {
        let mut side: BTreeMap<Decimal, Decimal> = BTreeMap::new();
        apply_level(&mut side, &pair("100.0", "1.5"));
        assert_eq!(side.get(&dec!(100.0)), Some(&dec!(1.5)));
        // update in place
        apply_level(&mut side, &pair("100.0", "2.0"));
        assert_eq!(side.get(&dec!(100.0)), Some(&dec!(2.0)));
        // zero size removes the level
        apply_level(&mut side, &pair("100.0", "0"));
        assert!(!side.contains_key(&dec!(100.0)));
    }

    #[test]
    fn apply_diff_updates_book_and_sequence() {
        let mut book = LocalBook {
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            last_update_id: 10,
        };
        let raw = RawDiffDepth {
            first_update_id: 11,
            final_update_id: 15,
            bids: vec![pair("100.0", "1.0"), pair("99.5", "2.0")],
            asks: vec![pair("100.5", "3.0")],
        };
        book.apply(&raw);
        assert_eq!(book.last_update_id, 15);
        assert_eq!(book.bids.len(), 2);
        assert_eq!(book.asks.get(&dec!(100.5)), Some(&dec!(3.0)));
    }

    #[test]
    fn to_orderbook_orders_bids_high_first_asks_low_first() {
        let mut book = LocalBook {
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            last_update_id: 0,
        };
        book.apply(&RawDiffDepth {
            first_update_id: 1,
            final_update_id: 1,
            bids: vec![pair("99.0", "1.0"), pair("100.0", "1.0")],
            asks: vec![pair("101.0", "1.0"), pair("100.5", "1.0")],
        });
        let ob = book.to_orderbook();
        assert_eq!(ob.bids[0].price, dec!(100.0)); // highest bid first
        assert_eq!(ob.asks[0].price, dec!(100.5)); // lowest ask first
    }
}
