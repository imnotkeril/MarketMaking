//! The connected SBE feed of one Binance spot symbol: socket, API key, REST snapshot and book (CODE-05).
//!
//! # Venue rules
//! From Binance's "SBE Market Data Streams" page, read 2026-12-23:
//! <https://github.com/binance/binance-spot-api-docs/blob/master/sbe-market-data-streams.md>
//!
//! - Endpoint `stream-sbe.binance.com:9443`, combined streams at `/stream?streams=<a>/<b>`, symbols lowercase. The
//!   streams named in the URL are the subscription; no `SUBSCRIBE` message is sent.
//! - An Ed25519 API key in the `X-MBX-APIKEY` header of the upgrade request; no signature, no key permission.
//! - Market data in binary frames (one SBE message each), `serverShutdown` as JSON text.
//! - A ping frame every 20 s, to be answered within a minute with its payload (tungstenite does it while reading).
//! - A connection lives 24 h at most. That close, a `serverShutdown`, any other close and silence longer than
//!   [`ConnectorConfig::stale_after`] all end the session; the next one starts after [`backoff`].
//! - 5 client messages a second (only pongs are sent here), 300 connection attempts per 5 minutes per IP.
//!
//! 429 / 418 / 403, on the upgrade or on the snapshot, put the venue on hold (`Retry-After`): nothing is sent
//! to it until the hold ends. Snapshots pay from the spot REST budget of the process ([`rest_budget::spot`]), which holds
//! the other callers of Binance spot too; while it is spent the socket stays and the snapshot waits.
//!
//! # The key
//! Only from the environment variable [`KEY_ENV`]: no config file holds it. tungstenite logs the whole upgrade request,
//! headers included, at `trace` level, so the handshake runs with logging switched off.
//!
//! # Where the data goes
//! The same [`Bus`] the JSON feed (`market_data::binance`) publishes on, so `legacy_spot`'s relay treats both alike:
//! the book kept by [`DepthSync`] with [`DepthRule::Spot`] from the REST snapshot and the `@depth` diffs, and the
//! trades. `@bestBidAsk` (only when the fast touch is on) goes where the `bookTicker` touches go. A lost session that
//! delivered something is reported as one [`MdPayload::Gap`] on that channel; the relay turns it into a gap per stream.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use shared_core::market::{InstrumentId, MdEvent, MdPayload, Stream, StreamGap};
use shared_core::types::{BotError, Level, Orderbook, Trade, Venue};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tracing::instrument::WithSubscriber;
use tracing::subscriber::NoSubscriber;
use tracing::{debug, info, warn};

use crate::bus::Bus;
use crate::platform::connectors::binance_depth::{parse_snapshot, DepthSnapshot};
use crate::platform::connectors::spot_md::{Frame, SpotMdDecoder, SpotMdFormat, SpotMdMsg};
use crate::platform::connectors::{backoff, ClockOffset, ConnectorConfig};
use crate::platform::terminal::book::{DepthRule, DepthSync, Outcome};
use crate::platform::terminal::rest_budget::{self, weight, LivePass, VenueBudget};

/// Environment variable with the Ed25519 API key of the SBE feed.
pub const KEY_ENV: &str = "BINANCE_SBE_API_KEY";

const KEY_HEADER: &str = "x-mbx-apikey";
const WS: &str = "wss://stream-sbe.binance.com:9443/stream?streams=";
/// Levels per side of the REST snapshot and of a published book: what `market_data::binance` uses.
const SNAPSHOT_LIMIT: u32 = 1000;
const PUBLISH_DEPTH: usize = 200;
/// Least time between two snapshot requests of one socket (weight 50 each).
const SNAPSHOT_EVERY: Duration = Duration::from_secs(1);
/// A frame that does not decode is logged once in this many.
const BAD_LOG_EVERY: u64 = 1000;

/// The API key, as the header that carries it. Never printed.
#[derive(Clone)]
pub(crate) struct ApiKey(HeaderValue);

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl ApiKey {
    /// Takes the key from `env` under [`KEY_ENV`].
    ///
    /// # Errors
    /// [`BotError::ConfigError`] when it is unset, empty or no header value; the text never holds the value.
    pub(crate) fn read(env: impl Fn(&str) -> Option<String>) -> Result<Self, BotError> {
        let way_out = "or set binance_spot_md to json";
        let value = env(KEY_ENV).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).ok_or_else(|| {
            BotError::ConfigError(format!(
                "binance_spot_md is sbe but the environment variable {KEY_ENV} is not set: it must hold an Ed25519 \
                 API key, {way_out}"
            ))
        })?;
        let mut header = HeaderValue::from_str(&value)
            .map_err(|_| BotError::ConfigError(format!("{KEY_ENV} has characters no API key has: fix it, {way_out}")))?;
        header.set_sensitive(true);
        Ok(Self(header))
    }
}

/// Where the feed connects to, with what key, and the budget its snapshots pay from.
#[derive(Debug, Clone)]
pub(crate) struct SbeSource {
    pub key: ApiKey,
    /// Combined-stream URL up to the stream names.
    pub ws: String,
    pub budget: Arc<VenueBudget>,
    pub snapshot_every: Duration,
}

impl SbeSource {
    pub(crate) fn live(key: ApiKey) -> Self {
        Self { key, ws: WS.to_string(), budget: rest_budget::spot(), snapshot_every: SNAPSHOT_EVERY }
    }
}

/// One symbol's feed: what it reads from and where it writes.
pub(crate) struct Feed {
    pub source: SbeSource,
    pub id: InstrumentId,
    /// REST API base, for `/depth`.
    pub rest: String,
    pub http: reqwest::Client,
    pub clock: Arc<ClockOffset>,
    pub cfg: ConnectorConfig,
    /// Also take `@bestBidAsk` for the touch.
    pub touch: bool,
    pub bus: Bus,
    /// Touches, and one [`MdPayload::Gap`] per lost session.
    pub side: mpsc::Sender<MdEvent>,
}

/// Why a session ended; `None` in place of it: nobody listens any more.
struct Lost {
    reason: String,
    /// Something was published, so the loss is reported.
    had_data: bool,
    /// The socket delivered market data, so the backoff starts over.
    streamed: bool,
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// What became of a decoded frame.
enum Delivery {
    Sent,
    Nothing,
    /// The snapshot is older than the stream: ask for another.
    Stale,
    /// The live book lost an update.
    Hole(String),
    /// Nobody listens any more.
    Gone,
}

impl Feed {
    fn url(&self) -> String {
        let s = self.id.symbol.to_ascii_lowercase();
        let touch = if self.touch { format!("/{s}@bestBidAsk") } else { String::new() };
        format!("{}{s}@trade/{s}@depth{touch}", self.source.ws)
    }

    fn event(&self, payload: MdPayload) -> MdEvent {
        let local = Utc::now();
        MdEvent { instrument: self.id.clone(), ts_exchange: self.clock.exchange_time(local), ts_local: local, payload }
    }

    /// Runs until the consumer of `side` is gone.
    pub(crate) async fn run(self) {
        let mut attempt: u32 = 0;
        loop {
            while let Err(hold) = self.source.budget.check() {
                warn!(symbol = %self.id.symbol, %hold, "sbe feed waits for the venue");
                tokio::time::sleep(hold.wait).await;
            }
            let Some(Lost { reason, had_data, streamed }) = self.session().await else { return };
            if streamed {
                attempt = 0;
            }
            attempt = attempt.saturating_add(1);
            warn!(symbol = %self.id.symbol, attempt, %reason, "sbe socket lost, reconnecting");
            if had_data {
                let gap = StreamGap { stream: Stream::Book, reason: format!("reconnect: {reason}") };
                if self.side.send(self.event(MdPayload::Gap(gap))).await.is_err() {
                    return;
                }
            }
            tokio::time::sleep(backoff(attempt, &self.cfg)).await;
        }
    }

    /// Asks for the snapshot `_pass` paid for.
    async fn snapshot(&self, _pass: LivePass<'_>) -> Result<DepthSnapshot, String> {
        let url = format!("{}/depth?symbol={}&limit={SNAPSHOT_LIMIT}", self.rest, self.id.symbol.to_ascii_uppercase());
        let resp = self.http.get(&url).send().await.map_err(|e| format!("GET {url}: {e}"))?;
        let status = resp.status();
        self.source.budget.observe(status.as_u16(), resp.headers());
        if !status.is_success() {
            return Err(format!("GET {url}: HTTP {status}"));
        }
        parse_snapshot(&resp.text().await.map_err(|e| format!("GET {url}: {e}"))?)
    }

    fn publish_book(&self, sync: &DepthSync) {
        let (bids, asks) = sync.book().top(PUBLISH_DEPTH);
        let levels = |v: Vec<(_, _)>| v.into_iter().map(|(p, q)| Level::new(p, q)).collect();
        let book = Orderbook {
            venue: Venue::Binance,
            bids: levels(bids),
            asks: levels(asks),
            timestamp: Utc::now(),
            sequence: sync.book().last_update_id(),
        };
        // No receiver: the relay is about to stop this task.
        let _ = self.bus.orderbook_tx.send(book);
    }

    /// The upgrade with the key. A refusal of the venue starts its hold.
    async fn connect(&self) -> Result<Socket, String> {
        let mut request = self.url().into_client_request().map_err(|e| format!("url: {e}"))?;
        request.headers_mut().insert(KEY_HEADER, self.source.key.0.clone());
        // Logging off: tungstenite traces the raw request, the key with it.
        let connect = tokio_tungstenite::connect_async(request).with_subscriber(NoSubscriber::default());
        match tokio::time::timeout(self.cfg.http_timeout, connect).await {
            Err(_) => Err("connect: timed out".into()),
            Ok(Err(WsError::Http(resp))) => {
                let status = resp.status();
                self.source.budget.observe(status.as_u16(), resp.headers());
                Err(format!("connect: HTTP {status}"))
            }
            Ok(Err(e)) => Err(format!("connect: {e}")),
            Ok(Ok((ws, _))) => Ok(ws),
        }
    }

    /// Asks for a snapshot, unless the venue holds us or the budget is spent (`held`: logged already).
    /// `true`: the book is loaded and published.
    async fn load_snapshot(&self, sync: &mut DepthSync, held: &mut bool) -> Result<bool, String> {
        let pass = match self.source.budget.live(weight::SPOT_DEPTH_1000) {
            Ok(pass) => pass,
            Err(hold) => {
                if !std::mem::replace(held, true) {
                    warn!(symbol = %self.id.symbol, %hold, "depth snapshot waits");
                }
                return Ok(false);
            }
        };
        *held = false;
        match self.snapshot(pass).await {
            Ok(s) => {
                // Too old for the buffered diffs: ask again.
                if let Outcome::Gap(reason) = sync.on_snapshot(&s) {
                    debug!(symbol = %self.id.symbol, %reason, "snapshot unusable");
                    return Ok(false);
                }
                self.publish_book(sync);
                Ok(true)
            }
            Err(e) if self.source.budget.check().is_err() => {
                warn!(symbol = %self.id.symbol, error = %e, "depth snapshot waits for the venue");
                Ok(false)
            }
            Err(e) => Err(format!("snapshot: {e}")),
        }
    }

    /// Takes one decoded frame to the bus or the side channel.
    async fn deliver(&self, msg: SpotMdMsg, sync: &mut DepthSync) -> Delivery {
        match msg {
            SpotMdMsg::Diff(diff) => {
                let live = sync.is_live();
                match sync.on_diff(diff) {
                    Outcome::Synced | Outcome::Applied => self.publish_book(sync),
                    // As the JSON feed: a hole in a live book ends the session.
                    Outcome::Gap(reason) if live => return Delivery::Hole(reason),
                    Outcome::Gap(_) => return Delivery::Stale,
                    Outcome::Buffered => return Delivery::Nothing,
                }
            }
            SpotMdMsg::Top(top) if self.touch => {
                if self.side.send(self.event(MdPayload::Book(top))).await.is_err() {
                    return Delivery::Gone;
                }
            }
            SpotMdMsg::Trades { ts, prints } => {
                for p in prints {
                    let trade = Trade {
                        trade_id: p.trade_id,
                        venue: Venue::Binance,
                        side: p.aggressor,
                        size: p.qty,
                        price: p.price,
                        timestamp: ts,
                        is_our_fill: false,
                    };
                    let _ = self.bus.trade_tx.send(trade);
                }
            }
            // Not subscribed to.
            SpotMdMsg::Top(_) | SpotMdMsg::Book(_) | SpotMdMsg::Control => return Delivery::Nothing,
        }
        Delivery::Sent
    }

    /// One socket session.
    async fn session(&self) -> Option<Lost> {
        let lost = |reason: String, had_data: bool, streamed: bool| Some(Lost { reason, had_data, streamed });
        let decoder = match SpotMdDecoder::new(SpotMdFormat::Sbe) {
            Ok(d) => d,
            Err(e) => return lost(e.to_string(), false, false),
        };
        let mut ws = match self.connect().await {
            Ok(ws) => ws,
            Err(e) => return lost(e, false, false),
        };
        info!(symbol = %self.id.symbol, touch = self.touch, "sbe socket connected");

        let mut sync = DepthSync::new(DepthRule::Spot);
        let (mut want_snapshot, mut held) = (true, false);
        let mut snapshot_at = Instant::now();
        // A snapshot alone is published data but says nothing about the socket.
        let (mut had_data, mut streamed) = (false, false);
        let mut bad: u64 = 0;
        let mut deadline = Instant::now() + self.cfg.stale_after;
        loop {
            // Asked for right after connecting, as the JSON feed does; the diffs wait in the socket meanwhile.
            if want_snapshot && Instant::now() >= snapshot_at {
                snapshot_at = Instant::now() + self.source.snapshot_every;
                match self.load_snapshot(&mut sync, &mut held).await {
                    Ok(loaded) => {
                        want_snapshot = !loaded;
                        had_data |= loaded;
                    }
                    Err(e) => return lost(e, had_data, streamed),
                }
            }
            let msg = tokio::select! {
                () = self.side.closed() => return None,
                () = tokio::time::sleep_until(deadline) => {
                    return lost(format!("stale: no market data for {} ms", self.cfg.stale_after.as_millis()), had_data, streamed);
                }
                () = tokio::time::sleep_until(snapshot_at), if want_snapshot => continue,
                m = ws.next() => m,
            };
            let bytes = match msg {
                None => return lost("stream ended".into(), had_data, streamed),
                Some(Err(e)) => return lost(format!("read: {e}"), had_data, streamed),
                Some(Ok(Message::Binary(b))) => b,
                Some(Ok(Message::Close(frame))) => return lost(format!("closed: {frame:?}"), had_data, streamed),
                Some(Ok(Message::Text(t))) => {
                    if is_server_shutdown(t.as_str()) {
                        return lost("the venue announced a shutdown".into(), had_data, streamed);
                    }
                    debug!(symbol = %self.id.symbol, text = t.as_str(), "sbe text frame");
                    continue;
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
            };
            let msg = match decoder.decode(Frame::Binary(&bytes)) {
                Ok(m) => m,
                // Skipped, as the JSON feed skips text it cannot read; a lost diff shows as a gap on the next one.
                Err(e) => {
                    if bad.is_multiple_of(BAD_LOG_EVERY) {
                        warn!(symbol = %self.id.symbol, error = %e, bad = bad + 1, "bad sbe frame skipped");
                    }
                    bad += 1;
                    continue;
                }
            };
            deadline = Instant::now() + self.cfg.stale_after;
            match self.deliver(msg, &mut sync).await {
                Delivery::Sent => (had_data, streamed) = (true, true),
                Delivery::Nothing => {}
                Delivery::Stale => want_snapshot = true,
                Delivery::Hole(reason) => return lost(format!("sequence gap: {reason}"), had_data, streamed),
                Delivery::Gone => return None,
            }
        }
    }
}

/// `{"e":"serverShutdown",...}`, bare or in the combined-stream envelope.
fn is_server_shutdown(text: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return false };
    let e = v.get("data").unwrap_or(&v).get("e");
    e.and_then(serde_json::Value::as_str) == Some("serverShutdown")
}

#[cfg(test)]
mod tests;
