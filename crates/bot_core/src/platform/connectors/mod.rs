//! Public market-data connectors implementing [`shared_core::market::MarketData`]
//! (platform F1-03: perps on Binance USD-M, Bybit linear, OKX swap; F1-04:
//! spot Gate + MEXC by REST polling, see [`spot`]).
//!
//! Each connector splits a [`Subscription`] into sockets ([`WsSpec`]), runs
//! every socket in [`run_ws`] (reconnect with exponential backoff, app-level
//! pings, stale detection, a [`StreamGap`] per covered instrument and stream
//! after each lost session) and feeds raw frames to a pure venue parser
//! ([`WsParser`]), tested on recorded messages. A clock task keeps
//! [`ClockOffset`] fresh from the venue `/time` endpoint.
//!
//! Public endpoints only: no keys, no order entry.

pub mod binance_depth;
#[cfg(feature = "sbe")]
pub mod binance_sbe;
pub mod binance_usdm;
pub mod bybit;
pub mod clock;
pub mod gate;
pub mod legacy_spot;
pub mod mexc;
pub mod okx;
pub(crate) mod spot;
pub mod spot_md;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer};
use shared_core::market::{InstrumentId, Kind, MarketData, MdEvent, MdPayload, Stream, StreamGap, Subscription, VenueId};
use shared_core::types::{BotError, Level, Venue};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use super::terminal::rest_budget::{spot_call, VenueBudget};

pub use binance_usdm::BinanceUsdm;
pub use bybit::BybitLinear;
pub use clock::ClockOffset;
pub use gate::GateSpot;
pub use legacy_spot::LegacySpot;
pub use mexc::MexcSpot;
pub use okx::OkxSwap;
pub use spot_md::{Frame, SpotMdDecoder, SpotMdError, SpotMdFormat, SpotMdMsg};

/// Tunables shared by all connectors.
#[derive(Debug, Clone)]
pub struct ConnectorConfig {
    /// First reconnect delay; doubles per failed attempt.
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    /// A socket that should be busy (books, BBO, mark ...) and delivers no
    /// event for this long is treated as dead and reconnected.
    pub stale_after: Duration,
    /// REST poll period for streams a venue has no WS for (Binance OI).
    pub poll_every: Duration,
    /// How often the exchange clock offset is re-measured.
    pub clock_every: Duration,
    /// Capacity of the event channel returned by `subscribe`.
    pub channel_capacity: usize,
    /// Levels per side in emitted book snapshots.
    pub book_depth: usize,
    /// Upper bound of venue topics per socket.
    pub topics_per_socket: usize,
    pub http_timeout: Duration,
    /// Binance spot only (F3-28): the touch ([`Stream::Bbo`]) also comes from
    /// `bookTicker`, ordered with the depth book by update id. Off by default,
    /// so a connector built without it publishes what it always did.
    pub fast_bbo: bool,
    /// Binance spot only (CODE-04): wire format of its market data. `json` unless asked for; `sbe` needs the cargo
    /// feature of that name ([`SpotMdFormat::ensure_available`]) and the key in `BINANCE_SBE_API_KEY`.
    pub spot_md: SpotMdFormat,
}

impl Default for ConnectorConfig {
    fn default() -> Self {
        Self {
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_mins(1),
            stale_after: Duration::from_secs(30),
            poll_every: Duration::from_secs(30),
            clock_every: Duration::from_mins(5),
            channel_capacity: 65_536,
            book_depth: 20,
            topics_per_socket: 100,
            http_timeout: Duration::from_secs(10),
            fast_bbo: false,
            spot_md: SpotMdFormat::Json,
        }
    }
}

/// The connector of `venue`: the one place that maps venue ids to connectors.
///
/// # Errors
/// An unknown venue, or an HTTP client that cannot be built.
pub fn build(venue: &VenueId, cfg: ConnectorConfig) -> Result<Arc<dyn MarketData>, BotError> {
    Ok(match venue.as_str() {
        "binance_usdm" => Arc::new(BinanceUsdm::new(cfg)?),
        "bybit_linear" => Arc::new(BybitLinear::new(cfg)?),
        "okx_swap" => Arc::new(OkxSwap::new(cfg)?),
        "gate" => Arc::new(GateSpot::new(cfg)?),
        "mexc" => Arc::new(MexcSpot::new(cfg)?),
        "mexc_spot" => Arc::new(MexcSpot::named(cfg, "mexc_spot")?),
        "binance_spot" => Arc::new(LegacySpot::new(Venue::Binance, cfg)?),
        "coinbase_spot" => Arc::new(LegacySpot::new(Venue::Coinbase, cfg)?),
        "kraken_spot" => Arc::new(LegacySpot::new(Venue::Kraken, cfg)?),
        _ => return Err(BotError::ConfigError(format!("no market-data connector for venue {venue}"))),
    })
}

/// Reconnect delay for failed attempt `attempt` (1-based).
#[must_use]
pub fn backoff(attempt: u32, cfg: &ConnectorConfig) -> Duration {
    let factor = 2u32.saturating_pow(attempt.max(1) - 1);
    cfg.initial_backoff.saturating_mul(factor).min(cfg.max_backoff)
}

/// Builds the HTTP client used for REST calls (OKX rejects requests without a
/// `User-Agent`).
pub(crate) fn http_client(cfg: &ConnectorConfig) -> Result<reqwest::Client, BotError> {
    reqwest::Client::builder()
        .user_agent("mm-platform/0.1")
        .timeout(cfg.http_timeout)
        .build()
        .map_err(|e| BotError::ConfigError(format!("http client: {e}")))
}

/// Transport / decode failure of a venue call. `BotError::VenueError` takes
/// the closed MM `Venue` enum, so string venues report here.
pub(crate) fn venue_err(venue: &VenueId, msg: impl std::fmt::Display) -> BotError {
    BotError::SerializationError(format!("{venue}: {msg}"))
}

/// GET + JSON decode. A call to Binance spot pays from the spot budget of the process.
pub(crate) async fn get_json<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    venue: &VenueId,
    url: &str,
) -> Result<T, BotError> {
    let paid = spot_call(url);
    fetch_json(http, venue, url, paid.as_ref().map(|(b, w)| (b.as_ref(), *w))).await
}

/// [`get_json`] of a periodic call that pays `weight` from `budget`: nothing is sent
/// without room or while the venue has us on hold, and a refusal stops the other callers.
pub(crate) async fn get_json_paid<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    venue: &VenueId,
    url: &str,
    budget: &VenueBudget,
    weight: u32,
) -> Result<T, BotError> {
    fetch_json(http, venue, url, Some((budget, weight))).await
}

async fn fetch_json<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    venue: &VenueId,
    url: &str,
    paid: Option<(&VenueBudget, u32)>,
) -> Result<T, BotError> {
    if let Some((budget, weight)) = paid {
        budget.poll(weight).map_err(|e| venue_err(venue, format!("GET {url}: {e}")))?;
    }
    let resp = http.get(url).send().await.map_err(|e| venue_err(venue, format!("GET {url}: {e}")))?;
    let status = resp.status();
    if let Some((budget, _)) = paid {
        budget.observe(status.as_u16(), resp.headers());
    }
    if !status.is_success() {
        return Err(venue_err(venue, format!("GET {url}: HTTP {status}")));
    }
    resp.json().await.map_err(|e| venue_err(venue, format!("decode {url}: {e}")))
}

/// Something that can fetch a venue's server time and owns its clock.
#[async_trait]
pub(crate) trait TimeSource: Send + Sync + 'static {
    async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError>;
    fn clock(&self) -> &ClockOffset;
    fn venue_id(&self) -> &VenueId;
}

/// Kraken answers on a connection of its own, which counts as well.
const MAX_ROUND_TRIP: chrono::Duration = chrono::Duration::seconds(3);

/// Measures the clock offset once.
pub(crate) async fn measure_clock<T: TimeSource + ?Sized>(src: &T) -> Result<i64, BotError> {
    measure_within(src, MAX_ROUND_TRIP).await
}

/// The error of an offset is up to half the round trip. A slow one is no
/// measurement: the last good offset stays, and without any nothing is opened.
async fn measure_within<T: TimeSource + ?Sized>(src: &T, max: chrono::Duration) -> Result<i64, BotError> {
    let sent = Utc::now();
    let server = src.fetch_server_time().await?;
    let received = Utc::now();
    let took = received - sent;
    if took > max {
        return Err(venue_err(src.venue_id(), format!("the answer took {} ms, too long to measure the clock", took.num_milliseconds())));
    }
    let offset = src.clock().record(sent, server, received);
    debug!(venue = %src.venue_id(), offset_ms = offset, "clock offset measured");
    Ok(offset)
}

/// Re-measures the clock every `every` until the event channel closes.
pub(crate) fn spawn_clock_task<T: TimeSource>(src: Arc<T>, every: Duration, tx: mpsc::Sender<MdEvent>) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = tx.closed() => return,
                () = tokio::time::sleep(every) => {}
            }
            if let Err(e) = measure_clock(src.as_ref()).await {
                warn!(venue = %src.venue_id(), error = %e, "clock offset refresh failed");
            }
        }
    });
}

/// Validates a subscription for a perp venue and maps venue symbols to ids.
pub(crate) fn perp_symbols(venue: &VenueId, sub: &Subscription) -> Result<Vec<InstrumentId>, BotError> {
    let mut out: Vec<InstrumentId> = Vec::new();
    for id in &sub.instruments {
        if &id.venue != venue || id.kind != Kind::Perp {
            return Err(BotError::ConfigError(format!("{id} is not a {venue} perp")));
        }
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    Ok(out)
}

/// One socket: where to connect, what to send, what it covers.
#[derive(Debug, Clone)]
pub(crate) struct WsSpec {
    /// Log label, e.g. `bybit_linear#0`.
    pub label: String,
    pub url: String,
    /// Text frames sent right after connecting (subscriptions).
    pub subscribe: Vec<String>,
    /// App-level ping: period and text frame.
    pub ping: Option<(Duration, String)>,
    /// `(instrument, stream)` pairs this socket feeds; each gets a gap event
    /// after a lost session.
    pub covers: Vec<(InstrumentId, Stream)>,
    /// Stale timeout; `None` when the socket only carries sparse streams
    /// (trades / liquidations) that may legitimately be silent.
    pub stale_after: Option<Duration>,
}

/// Streams that may be silent for minutes on a quiet instrument.
pub(crate) fn is_sparse(stream: Stream) -> bool {
    matches!(stream, Stream::Trades | Stream::Liquidations)
}

/// Stale timeout for a socket covering `streams`.
pub(crate) fn stale_for(streams: &HashSet<Stream>, cfg: &ConnectorConfig) -> Option<Duration> {
    streams.iter().any(|s| !is_sparse(*s)).then_some(cfg.stale_after)
}

/// A venue's frame parser.
pub(crate) trait WsParser: Send + 'static {
    /// Parses one text frame into `out`. `Err` means continuity was lost (a
    /// sequence gap): the session ends and the socket reconnects.
    fn parse(&mut self, text: &str, local: DateTime<Utc>, clock: &ClockOffset, out: &mut Vec<MdEvent>) -> Result<(), String>;

    /// Called before each new session (drop local books).
    fn reset(&mut self) {}
}

/// Runs one socket until the event channel closes.
pub(crate) async fn run_ws<P: WsParser>(
    spec: WsSpec,
    mut parser: P,
    clock: Arc<ClockOffset>,
    tx: mpsc::Sender<MdEvent>,
    cfg: ConnectorConfig,
) {
    let mut attempt: u32 = 0;
    loop {
        parser.reset();
        let outcome = tokio::select! {
            () = tx.closed() => return,
            r = session(&spec, &mut parser, &clock, &tx) => r,
        };
        let reason = match outcome {
            SessionEnd::ConsumerGone => return,
            SessionEnd::Lost { reason, had_data } => {
                if had_data {
                    attempt = 0;
                }
                reason
            }
        };
        attempt = attempt.saturating_add(1);
        warn!(socket = %spec.label, attempt, %reason, "market-data socket lost, reconnecting");
        if !emit_gaps(&spec, &reason, &clock, &tx).await {
            return;
        }
        let delay = backoff(attempt, &cfg);
        tokio::select! {
            () = tx.closed() => return,
            () = tokio::time::sleep(delay) => {}
        }
    }
}

enum SessionEnd {
    ConsumerGone,
    Lost { reason: String, had_data: bool },
}

async fn session<P: WsParser>(spec: &WsSpec, parser: &mut P, clock: &ClockOffset, tx: &mpsc::Sender<MdEvent>) -> SessionEnd {
    let lost = |reason: String, had_data: bool| SessionEnd::Lost { reason, had_data };
    let (ws, _) = match tokio_tungstenite::connect_async(spec.url.as_str()).await {
        Ok(v) => v,
        Err(e) => return lost(format!("connect: {e}"), false),
    };
    let (mut write, mut read) = ws.split();
    for frame in &spec.subscribe {
        if let Err(e) = write.send(Message::Text(frame.clone().into())).await {
            return lost(format!("subscribe: {e}"), false);
        }
    }
    info!(socket = %spec.label, covers = spec.covers.len(), "market-data socket connected");

    let ping_every = spec.ping.as_ref().map_or(Duration::from_hours(1), |(d, _)| *d);
    let mut ping = tokio::time::interval(ping_every);
    ping.tick().await;
    let mut last_event = tokio::time::Instant::now();
    let mut had_data = false;
    let mut out: Vec<MdEvent> = Vec::new();
    let stale = spec.stale_after.unwrap_or(Duration::from_hours(24));

    loop {
        let deadline = last_event + stale;
        let msg = tokio::select! {
            _ = ping.tick() => {
                if let Some((_, text)) = &spec.ping {
                    if let Err(e) = write.send(Message::Text(text.clone().into())).await {
                        return lost(format!("ping: {e}"), had_data);
                    }
                }
                continue;
            }
            () = tokio::time::sleep_until(deadline) => {
                return lost(format!("stale: no events for {}s", stale.as_secs()), had_data);
            }
            m = read.next() => m,
        };
        let text = match msg {
            None => return lost("stream ended".into(), had_data),
            Some(Err(e)) => return lost(format!("read: {e}"), had_data),
            Some(Ok(Message::Text(t))) => t,
            Some(Ok(Message::Close(frame))) => return lost(format!("closed: {frame:?}"), had_data),
            Some(Ok(_)) => continue,
        };
        out.clear();
        if let Err(reason) = parser.parse(text.as_str(), Utc::now(), clock, &mut out) {
            return lost(reason, had_data);
        }
        if out.is_empty() {
            continue;
        }
        had_data = true;
        last_event = tokio::time::Instant::now();
        for ev in out.drain(..) {
            if tx.send(ev).await.is_err() {
                return SessionEnd::ConsumerGone;
            }
        }
    }
}

/// Emits one gap per covered pair; `false` when the consumer is gone.
async fn emit_gaps(spec: &WsSpec, reason: &str, clock: &ClockOffset, tx: &mpsc::Sender<MdEvent>) -> bool {
    let local = Utc::now();
    for (id, stream) in &spec.covers {
        let ev = MdEvent {
            instrument: id.clone(),
            ts_exchange: clock.exchange_time(local),
            ts_local: local,
            payload: MdPayload::Gap(StreamGap { stream: *stream, reason: format!("reconnect: {reason}") }),
        };
        if tx.send(ev).await.is_err() {
            return false;
        }
    }
    true
}

/// Splits topics into socket-sized chunks.
pub(crate) fn chunk<T: Clone>(items: &[T], size: usize) -> Vec<Vec<T>> {
    items.chunks(size.max(1)).map(<[T]>::to_vec).collect()
}

// ---------- parsing helpers ----------

/// Builds an event; `ts_ms` is the venue's event time when it sends one.
pub(crate) fn event(id: &InstrumentId, ts_ms: Option<i64>, local: DateTime<Utc>, clock: &ClockOffset, payload: MdPayload) -> MdEvent {
    let ts_exchange = ts_ms.and_then(DateTime::from_timestamp_millis).unwrap_or_else(|| clock.exchange_time(local));
    MdEvent { instrument: id.clone(), ts_exchange, ts_local: local, payload }
}

/// Parses a venue decimal (plain or scientific).
pub(crate) fn parse_dec(s: &str) -> Option<Decimal> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<Decimal>().ok().or_else(|| Decimal::from_scientific(s).ok())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NumOrStr {
    Str(String),
    Int(i64),
    Float(f64),
}

/// serde: decimal from a JSON string or number.
pub(crate) fn de_dec<'de, D: Deserializer<'de>>(d: D) -> Result<Decimal, D::Error> {
    de_dec_opt(d)?.ok_or_else(|| serde::de::Error::custom("empty decimal"))
}

/// serde: optional decimal; `""` and `null` are `None`.
pub(crate) fn de_dec_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Decimal>, D::Error> {
    match Option::<NumOrStr>::deserialize(d)? {
        None => Ok(None),
        Some(NumOrStr::Str(s)) if s.trim().is_empty() => Ok(None),
        Some(NumOrStr::Str(s)) => parse_dec(&s).map(Some).ok_or_else(|| serde::de::Error::custom(format!("bad decimal {s:?}"))),
        Some(NumOrStr::Int(i)) => Ok(Some(Decimal::from(i))),
        Some(NumOrStr::Float(f)) => Decimal::try_from(f).map(Some).map_err(serde::de::Error::custom),
    }
}

/// serde: optional integer from a JSON string or number; `""` is `None`.
pub(crate) fn de_i64_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    match Option::<NumOrStr>::deserialize(d)? {
        None => Ok(None),
        Some(NumOrStr::Str(s)) if s.trim().is_empty() => Ok(None),
        Some(NumOrStr::Str(s)) => s.trim().parse().map(Some).map_err(serde::de::Error::custom),
        Some(NumOrStr::Int(i)) => Ok(Some(i)),
        Some(NumOrStr::Float(f)) => Ok(Some(f as i64)),
    }
}

/// `[[price, size, ...], ...]` -> levels (extra columns ignored).
pub(crate) fn levels(raw: &[Vec<String>]) -> Result<Vec<Level>, String> {
    raw.iter()
        .map(|l| match (l.first().and_then(|p| parse_dec(p)), l.get(1).and_then(|q| parse_dec(q))) {
            (Some(p), Some(q)) => Ok(Level::new(p, q)),
            _ => Err(format!("bad level {l:?}")),
        })
        .collect()
}

/// Local L2 book for venues that send snapshot + delta (Bybit).
#[derive(Debug, Default)]
pub(crate) struct L2Book {
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
    pub last_update: Option<u64>,
}

impl L2Book {
    pub fn replace(&mut self, bids: &[Level], asks: &[Level], update: u64) {
        self.bids.clear();
        self.asks.clear();
        self.apply(bids, asks, update);
    }

    pub fn apply(&mut self, bids: &[Level], asks: &[Level], update: u64) {
        for (side, lv) in [(&mut self.bids, bids), (&mut self.asks, asks)] {
            for l in lv {
                if l.size.is_zero() {
                    side.remove(&l.price);
                } else {
                    side.insert(l.price, l.size);
                }
            }
        }
        self.last_update = Some(update);
    }

    /// Top `depth` levels: bids descending, asks ascending.
    pub fn top(&self, depth: usize) -> (Vec<Level>, Vec<Level>) {
        let bids = self.bids.iter().rev().take(depth).map(|(p, q)| Level::new(*p, *q)).collect();
        let asks = self.asks.iter().take(depth).map(|(p, q)| Level::new(*p, *q)).collect();
        (bids, asks)
    }
}

/// Symbol -> instrument id lookup plus the wanted streams.
#[derive(Debug, Clone)]
pub(crate) struct Wanted {
    pub by_symbol: HashMap<String, InstrumentId>,
    pub streams: HashSet<Stream>,
}

impl Wanted {
    pub fn new(ids: &[InstrumentId], streams: impl IntoIterator<Item = Stream>) -> Self {
        Self {
            by_symbol: ids.iter().map(|i| (i.symbol.clone(), i.clone())).collect(),
            streams: streams.into_iter().collect(),
        }
    }

    pub fn get(&self, symbol: &str, stream: Stream) -> Option<&InstrumentId> {
        if self.streams.contains(&stream) { self.by_symbol.get(symbol) } else { None }
    }
}

/// Wanted streams of a subscription that the connector supports.
pub(crate) fn requested(sub: &Subscription, supported: &[Stream]) -> HashSet<Stream> {
    sub.streams.iter().copied().filter(|s| supported.contains(s)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answers after a while, with a clock 5 s ahead of ours.
    struct SlowClock(ClockOffset, VenueId, Duration);

    #[async_trait]
    impl TimeSource for SlowClock {
        async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError> {
            tokio::time::sleep(self.2).await;
            Ok(Utc::now() + chrono::Duration::seconds(5))
        }
        fn clock(&self) -> &ClockOffset {
            &self.0
        }
        fn venue_id(&self) -> &VenueId {
            &self.1
        }
    }

    #[tokio::test]
    async fn should_not_take_a_clock_offset_from_a_slow_answer() {
        let mut src = SlowClock(ClockOffset::default(), VenueId::new("x").unwrap(), Duration::from_millis(60));
        let max = chrono::Duration::milliseconds(30);
        let err = measure_within(&src, max).await.unwrap_err().to_string();
        assert!(err.contains("too long"), "{err}");
        assert_eq!(src.0.get(), None, "still unknown, so nothing may be opened");
        src.2 = Duration::ZERO;
        let good = measure_within(&src, max).await.unwrap();
        src.2 = Duration::from_millis(60);
        measure_within(&src, max).await.unwrap_err();
        assert_eq!(src.0.get(), Some(good), "the last good one stays");
    }

    /// `{"symbols":[1,2,3]}`, gzip.
    const GZIP: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x0a, 0xab, 0x56, 0x2a, 0xae, 0xcc, 0x4d,
        0xca, 0xcf, 0x29, 0x56, 0xb2, 0x8a, 0x36, 0xd4, 0x31, 0xd2, 0x31, 0x8e, 0xad, 0x05, 0x00, 0x26,
        0xfd, 0x00, 0x65, 0x13, 0x00, 0x00, 0x00,
    ];

    /// The catalog of Binance spot is 18 MB plain and 0.3 MB packed: without
    /// compression it does not fit into the timeout.
    #[tokio::test]
    async fn should_ask_for_gzip_and_unpack_the_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/exchangeInfo", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(s.read_u8().await.unwrap());
            }
            let head = format!("HTTP/1.1 200 OK\r\ncontent-encoding: gzip\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", GZIP.len());
            s.write_all(head.as_bytes()).await.unwrap();
            s.write_all(GZIP).await.unwrap();
            String::from_utf8(request).unwrap().to_lowercase()
        });
        let http = http_client(&ConnectorConfig::default()).unwrap();
        let got: Result<serde_json::Value, _> = get_json(&http, &VenueId::new("binance_spot").unwrap(), &url).await;
        let request = server.await.unwrap();
        assert!(request.lines().any(|l| l.starts_with("accept-encoding:") && l.contains("gzip")), "{request}");
        assert_eq!(got.unwrap()["symbols"][2], 3);
    }

    #[test]
    fn should_build_the_connector_of_each_venue_and_refuse_others() {
        for venue in ["binance_usdm", "bybit_linear", "okx_swap", "gate", "mexc", "mexc_spot", "binance_spot", "coinbase_spot", "kraken_spot"] {
            let id = VenueId::new(venue).unwrap();
            assert_eq!(build(&id, ConnectorConfig::default()).unwrap().venue(), &id);
        }
        let err = build(&VenueId::new("nowhere").unwrap(), ConnectorConfig::default()).err().unwrap();
        assert!(err.to_string().contains("nowhere"), "{err}");
    }

    #[test]
    fn should_double_backoff_up_to_the_cap() {
        let c = ConnectorConfig::default();
        assert_eq!(backoff(1, &c), Duration::from_secs(1));
        assert_eq!(backoff(3, &c), Duration::from_secs(4));
        assert_eq!(backoff(30, &c), Duration::from_mins(1));
    }

    #[test]
    fn should_parse_plain_scientific_and_reject_garbage_decimals() {
        assert_eq!(parse_dec("0.00001002"), Some(dec!(0.00001002)));
        assert_eq!(parse_dec("1.5e-5"), Some(dec!(0.000015)));
        assert_eq!(parse_dec(""), None);
        assert_eq!(parse_dec("abc"), None);
    }

    #[test]
    fn should_keep_bids_descending_and_drop_zero_levels() {
        let mut b = L2Book::default();
        b.replace(&[Level::new(dec!(99), dec!(1)), Level::new(dec!(100), dec!(2))], &[Level::new(dec!(101), dec!(1))], 1);
        b.apply(&[Level::new(dec!(100), dec!(0))], &[Level::new(dec!(100.5), dec!(3))], 2);
        let (bids, asks) = b.top(5);
        assert_eq!(bids, vec![Level::new(dec!(99), dec!(1))]);
        assert_eq!(asks[0], Level::new(dec!(100.5), dec!(3)));
        assert_eq!(b.last_update, Some(2));
    }

    #[test]
    fn should_reject_instruments_of_other_venues_or_kinds() {
        let v = VenueId::new("bybit_linear").unwrap();
        let ok: InstrumentId = "bybit_linear:BTCUSDT:perp".parse().unwrap();
        let other: InstrumentId = "okx_swap:BTC-USDT-SWAP:perp".parse().unwrap();
        let spot: InstrumentId = "bybit_linear:BTCUSDT:spot".parse().unwrap();
        let sub = |ids: Vec<InstrumentId>| Subscription { instruments: ids, streams: vec![Stream::Book] };
        assert_eq!(perp_symbols(&v, &sub(vec![ok.clone(), ok.clone()])).unwrap(), vec![ok.clone()]);
        assert!(perp_symbols(&v, &sub(vec![ok.clone(), other])).is_err());
        assert!(perp_symbols(&v, &sub(vec![spot])).is_err());
    }

    #[test]
    fn should_only_time_out_sockets_with_busy_streams() {
        let c = ConnectorConfig::default();
        assert_eq!(stale_for(&[Stream::Trades, Stream::Liquidations].into(), &c), None);
        assert_eq!(stale_for(&[Stream::Trades, Stream::Book].into(), &c), Some(c.stale_after));
    }
}

/// Live smoke helpers (`cargo test -p bot_core --lib platform::connectors -- --ignored --nocapture`).
#[cfg(test)]
pub(crate) mod smoke {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use shared_core::market::{MarketData, MdPayload, Stream, Subscription};
    use shared_core::types::Side;

    /// Subscribes `symbols` to every supported stream for `secs` and checks
    /// rows > 0 for every busy stream plus the aggressor side against the BBO.
    /// `check_side = false` skips the aggressor assertion (venues whose public
    /// side is known to be unreliable; the numbers are still printed).
    pub async fn run(md: &dyn MarketData, symbols: &[&str], secs: u64, check_side: bool) {
        let instruments = md.instruments().await.expect("instruments");
        assert!(instruments.len() > 50, "too few instruments: {}", instruments.len());
        let ids: Vec<_> = symbols
            .iter()
            .map(|s| instruments.iter().find(|i| i.id.symbol == *s).unwrap_or_else(|| panic!("{s} not listed")).id.clone())
            .collect();
        md.server_time().await.expect("server time");

        let mut rx = md
            .subscribe(Subscription { instruments: ids, streams: md.supported_streams().to_vec() })
            .await
            .expect("subscribe");
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        // BBO and trades may come on different sockets (Binance), so match
        // each trade with the last BBO before it in exchange time.
        let (mut bbos, mut trades) = (Vec::new(), Vec::new());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            let key = ev.stream().map_or_else(|| "gap".to_string(), |s| s.as_str().to_string());
            *counts.entry(key).or_default() += 1;
            if ev.instrument.symbol != symbols[0] {
                continue;
            }
            match ev.payload {
                MdPayload::Bbo(b) => bbos.push((ev.ts_exchange, b)),
                MdPayload::Trade(tp) => trades.push((ev.ts_exchange, tp)),
                _ => {}
            }
        }
        bbos.sort_by_key(|(ts, _)| *ts);
        let (mut agree, mut disagree) = (0usize, 0usize);
        for (ts, tp) in &trades {
            let n = bbos.partition_point(|(b_ts, _)| b_ts < ts);
            let Some((_, b)) = n.checked_sub(1).map(|i| &bbos[i]) else { continue };
            let mid = (b.bid + b.ask) / rust_decimal::Decimal::TWO;
            match tp.price.cmp(&mid) {
                std::cmp::Ordering::Equal => {}
                o if (o == std::cmp::Ordering::Greater) == (tp.aggressor == Side::Buy) => agree += 1,
                _ => disagree += 1,
            }
        }
        // Polled venues (1 s BBO) cannot be checked against the BBO; use the
        // tick rule instead: an uptick print is mostly a buy.
        let (mut up_agree, mut up_disagree) = (0usize, 0usize);
        trades.sort_by_key(|(ts, _)| *ts);
        for w in trades.windows(2) {
            let (prev, cur) = (&w[0].1, &w[1].1);
            match cur.price.cmp(&prev.price) {
                std::cmp::Ordering::Equal => {}
                o if (o == std::cmp::Ordering::Greater) == (cur.aggressor == Side::Buy) => up_agree += 1,
                _ => up_disagree += 1,
            }
        }
        println!(
            "{} {} instruments, clock offset {:?} ms; counts {counts:?}; aggressor vs prior BBO agree {agree} disagree {disagree}; tick rule agree {up_agree} disagree {up_disagree}",
            md.venue(),
            instruments.len(),
            md.clock_offset_ms()
        );
        if agree + disagree < 200 {
            agree = up_agree;
            disagree = up_disagree;
        }
        for s in md.supported_streams() {
            if *s != Stream::Liquidations {
                assert!(counts.get(s.as_str()).copied().unwrap_or(0) > 0, "{}: no {s} events", md.venue());
            }
        }
        if check_side {
            assert!(agree > 2 * disagree, "{}: aggressor side looks inverted", md.venue());
        }
    }
}
