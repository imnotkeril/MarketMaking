//! Binance / Coinbase / Kraken spot as [`MarketData`] (F3-14): the WS feeds of
//! the `bot` ([`crate::market_data`]) run unchanged on a private [`Bus`] per
//! instrument, and their books and prints become [`MdEvent`]s of
//! `binance_spot`, `coinbase_spot` and `kraken_spot`. Instrument metadata and
//! the server time come from public endpoints. No keys, no order entry.
//!
//! The feeds reconnect on their own and do not say so. A [`StreamGap`] is
//! therefore derived from what they publish: the book sequence going back
//! (Coinbase and Kraken count per connection), a lagged private channel, or no
//! book for a while (Binance, whose update ids survive a reconnect).
//!
//! Fast touch (F3-28, [`ConnectorConfig::fast_bbo`]): on Binance the
//! [`Stream::Bbo`] also comes from the `bookTicker` socket of the symbol, which
//! is ahead of `depth@100ms` by tens of ms most of the time and behind it now
//! and then. Both carry the venue's book update id, and the relay forwards a
//! touch only when its id is newer than the last one it forwarded, so an older
//! depth batch never overwrites a newer touch and a late ticker never undoes a
//! newer book. The book itself is published as before; a lost ticker socket
//! leaves the depth top as the touch, so it reports no gap.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::market::{
    Bbo, BookSnapshot, Instrument, InstrumentId, InstrumentStatus, Kind, MarketData, MdEvent, MdPayload, Stream, StreamGap,
    Subscription, TradePrint, VenueId,
};
use shared_core::types::{BotError, Level, Orderbook, Trade, Venue};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tracing::warn;

#[cfg(feature = "sbe")]
use super::binance_sbe::feed::{ApiKey, Feed, SbeSource};
use super::gate::spot_symbols;
use super::spot::step_from_precision;
#[cfg(any(test, feature = "sbe"))]
use super::spot_md::SpotMdFormat;
use super::{
    de_dec, de_dec_opt, get_json, http_client, measure_clock, requested, run_ws, spawn_clock_task, venue_err, ClockOffset,
    ConnectorConfig, TimeSource, WsParser, WsSpec,
};
use crate::bus::Bus;
use crate::config::ReconnectConfig;
use crate::market_data;

const SUPPORTED: [Stream; 3] = [Stream::Book, Stream::Bbo, Stream::Trades];

const BINANCE_REST: &str = "https://api.binance.com/api/v3";
const COINBASE_REST: &str = "https://api.coinbase.com/api/v3/brokerage";
const KRAKEN_REST: &str = "https://api.kraken.com/0/public";
const KRAKEN_WS: &str = "wss://ws.kraken.com/v2";
const BINANCE_WS: &str = "wss://stream.binance.com:9443/ws";

/// Touches waiting for the relay; the socket waits when it is full.
const TICKS: usize = 1024;

/// Binance publishes a book every 100 ms on a liquid pair, and its reconnect
/// (backoff, connect, REST snapshot) takes longer than this.
const BINANCE_SILENCE: Duration = Duration::from_millis(1500);

/// Platform id of a spot venue of the `bot`.
#[must_use]
pub const fn venue_name(venue: Venue) -> &'static str {
    match venue {
        Venue::Binance => "binance_spot",
        Venue::Coinbase => "coinbase_spot",
        Venue::Kraken => "kraken_spot",
    }
}

/// One of the three spot venues of the `bot`.
pub struct LegacySpot {
    inner: Arc<Inner>,
}

struct Inner {
    spot: Venue,
    venue: VenueId,
    http: reqwest::Client,
    clock: Arc<ClockOffset>,
    cfg: ConnectorConfig,
    /// REST base of Binance (time, catalog, the SBE feed's snapshot).
    binance_rest: String,
    /// The SBE feed, when that is Binance's format.
    #[cfg(feature = "sbe")]
    sbe: Option<SbeSource>,
}

/// The source of the SBE feed, when `venue` and `cfg` ask for one; the key comes from `env`.
///
/// # Errors
/// [`BotError::ConfigError`] without a usable key: there is no falling back to JSON.
#[cfg(feature = "sbe")]
fn sbe_source(venue: Venue, cfg: &ConnectorConfig, env: impl Fn(&str) -> Option<String>) -> Result<Option<SbeSource>, BotError> {
    if venue != Venue::Binance || cfg.spot_md != SpotMdFormat::Sbe {
        return Ok(None);
    }
    Ok(Some(SbeSource::live(ApiKey::read(env)?)))
}

impl LegacySpot {
    /// # Errors
    /// HTTP client construction failure; for Binance with `sbe`, a build without the feature or a missing API key.
    pub fn new(venue: Venue, cfg: ConnectorConfig) -> Result<Self, BotError> {
        if venue == Venue::Binance {
            cfg.spot_md.ensure_available()?;
        }
        let inner = Inner {
            spot: venue,
            venue: VenueId::new(venue_name(venue))?,
            http: http_client(&cfg)?,
            clock: Arc::new(ClockOffset::new()),
            binance_rest: BINANCE_REST.to_string(),
            #[cfg(feature = "sbe")]
            sbe: sbe_source(venue, &cfg, |name| std::env::var(name).ok())?,
            cfg,
        };
        Ok(Self { inner: Arc::new(inner) })
    }

    /// Binance with its SBE feed and REST pointed at a mock.
    #[cfg(all(test, feature = "sbe"))]
    pub(crate) fn sbe_at(cfg: &ConnectorConfig, source: SbeSource, rest: String) -> Self {
        let mut inner = Self::new(Venue::Binance, ConnectorConfig { spot_md: SpotMdFormat::Json, ..cfg.clone() }).expect("connector");
        let i = Arc::get_mut(&mut inner.inner).expect("sole owner");
        (i.sbe, i.binance_rest, i.cfg.spot_md) = (Some(source), rest, SpotMdFormat::Sbe);
        inner
    }
}

#[async_trait]
impl TimeSource for Inner {
    async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError> {
        let url = match self.spot {
            Venue::Binance => format!("{}/time", self.binance_rest),
            Venue::Coinbase => format!("{COINBASE_REST}/time"),
            Venue::Kraken => {
                let time = tokio::time::timeout(self.cfg.http_timeout, kraken_time()).await;
                return time.unwrap_or_else(|_| Err("ping timed out".into())).map_err(|e| venue_err(&self.venue, e));
            }
        };
        let v: serde_json::Value = get_json(&self.http, &self.venue, &url).await?;
        parse_time(self.spot, &v).ok_or_else(|| venue_err(&self.venue, "bad server time"))
    }
    fn clock(&self) -> &ClockOffset {
        &self.clock
    }
    fn venue_id(&self) -> &VenueId {
        &self.venue
    }
}

#[async_trait]
impl MarketData for LegacySpot {
    fn venue(&self) -> &VenueId {
        &self.inner.venue
    }

    fn supported_streams(&self) -> &[Stream] {
        &SUPPORTED
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
        let i = &self.inner;
        let url = match i.spot {
            // The permission sets are most of its 18 MB and nobody reads them.
            Venue::Binance => format!("{}/exchangeInfo?showPermissionSets=false", i.binance_rest),
            Venue::Coinbase => format!("{COINBASE_REST}/market/products?product_type=SPOT"),
            Venue::Kraken => format!("{KRAKEN_REST}/AssetPairs"),
        };
        let v: serde_json::Value = get_json(&i.http, &i.venue, &url).await?;
        parse_instruments(i.spot, &i.venue, v).map_err(|e| venue_err(&i.venue, e))
    }

    async fn server_time(&self) -> Result<DateTime<Utc>, BotError> {
        self.inner.fetch_server_time().await
    }

    fn clock_offset_ms(&self) -> Option<i64> {
        self.inner.clock.get()
    }

    async fn subscribe(&self, sub: Subscription) -> Result<mpsc::Receiver<MdEvent>, BotError> {
        let i = &self.inner;
        let ids = spot_symbols(&i.venue, &sub)?;
        let streams = requested(&sub, &SUPPORTED);
        let (tx, rx) = mpsc::channel(i.cfg.channel_capacity);
        if let Err(e) = measure_clock(i.as_ref()).await {
            warn!(venue = %i.venue, error = %e, "initial clock offset failed");
        }
        spawn_clock_task(Arc::clone(&self.inner), i.cfg.clock_every, tx.clone());
        let silence = match i.spot {
            Venue::Binance => BINANCE_SILENCE,
            Venue::Coinbase | Venue::Kraken => i.cfg.stale_after,
        };
        let fast = i.spot == Venue::Binance && i.cfg.fast_bbo && streams.contains(&Stream::Bbo);
        for id in ids {
            // A print carries no symbol: one bus per instrument.
            let (bus, _, _) = Bus::new();
            let feeds = (bus.subscribe_orderbook(), bus.subscribe_trades());
            let (ticks, tasks) = i.spawn_sources(&id, &bus, fast);
            let relay = Relay::new(id, streams.clone(), Arc::clone(&i.clock));
            let tx = tx.clone();
            tokio::spawn(async move {
                relay.pump(feeds, ticks, silence, tx).await;
                bus.shutdown.store(true, Ordering::Relaxed);
                for task in tasks {
                    task.abort();
                }
            });
        }
        Ok(rx)
    }
}

impl Inner {
    /// Starts what feeds one instrument: the tasks, and the side channel of touches (and, from the SBE feed, of lost
    /// sessions).
    fn spawn_sources(&self, id: &InstrumentId, bus: &Bus, fast: bool) -> (Option<mpsc::Receiver<MdEvent>>, Vec<JoinHandle<()>>) {
        #[cfg(feature = "sbe")]
        if let Some(source) = &self.sbe {
            let (side, rx) = mpsc::channel(TICKS);
            let feed = Feed {
                source: source.clone(),
                id: id.clone(),
                rest: self.binance_rest.clone(),
                http: self.http.clone(),
                clock: Arc::clone(&self.clock),
                cfg: self.cfg.clone(),
                touch: fast,
                bus: bus.clone(),
                side,
            };
            return (Some(rx), vec![tokio::spawn(feed.run())]);
        }
        let mut tasks = vec![spawn_feed(self.spot, bus.clone(), id.symbol.clone(), &self.cfg)];
        let ticks = fast.then(|| {
            let (rx, task) = spawn_ticker(id, &self.clock, &self.cfg);
            tasks.push(task);
            rx
        });
        (ticks, tasks)
    }
}

/// The `bot`'s feed of one symbol on `bus`.
fn spawn_feed(venue: Venue, bus: Bus, symbol: String, cfg: &ConnectorConfig) -> tokio::task::JoinHandle<()> {
    let reconnect = ReconnectConfig {
        initial_backoff_secs: cfg.initial_backoff.as_secs().max(1),
        max_backoff_secs: cfg.max_backoff.as_secs().max(1),
        degraded_after_attempts: 5,
        down_after_attempts: 10,
    };
    let depth = cfg.book_depth;
    match venue {
        Venue::Binance => tokio::spawn(market_data::binance::run(bus, symbol, depth, reconnect)),
        Venue::Coinbase => tokio::spawn(market_data::coinbase::run(bus, symbol, depth, reconnect)),
        Venue::Kraken => tokio::spawn(market_data::kraken::run(bus, symbol, depth, reconnect)),
    }
}

/// The `bookTicker` socket of one Binance symbol. A touch travels to the
/// relay as a one-level book so that its update id comes along; it leaves the
/// relay as a [`Bbo`] only.
fn spawn_ticker(
    id: &InstrumentId,
    clock: &Arc<ClockOffset>,
    cfg: &ConnectorConfig,
) -> (mpsc::Receiver<MdEvent>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(TICKS);
    let spec = WsSpec {
        label: format!("binance_spot:{}@bookTicker", id.symbol),
        url: format!("{BINANCE_WS}/{}@bookTicker", id.symbol.to_lowercase()),
        subscribe: Vec::new(),
        // The venue pings; the socket answers by itself.
        ping: None,
        // The depth top stays the touch meanwhile: nothing to report.
        covers: Vec::new(),
        stale_after: Some(cfg.stale_after),
    };
    let parser = TickerParser { id: id.clone() };
    (rx, tokio::spawn(run_ws(spec, parser, Arc::clone(clock), tx, cfg.clone())))
}

/// Binance spot `<symbol>@bookTicker`; `u` is the book update id the touch
/// is valid at, the same counter as the `u` of `depth@100ms`.
#[derive(Deserialize)]
pub(super) struct RawTicker {
    u: u64,
    #[serde(rename = "b", deserialize_with = "de_dec")]
    bid: Decimal,
    #[serde(rename = "B", deserialize_with = "de_dec")]
    bid_size: Decimal,
    #[serde(rename = "a", deserialize_with = "de_dec")]
    ask: Decimal,
    #[serde(rename = "A", deserialize_with = "de_dec")]
    ask_size: Decimal,
}

impl RawTicker {
    /// The touch as a one-level book that carries its update id (shared with `spot_md`, the format switch).
    pub(super) fn top(&self) -> BookSnapshot {
        BookSnapshot {
            bids: vec![Level::new(self.bid, self.bid_size)],
            asks: vec![Level::new(self.ask, self.ask_size)],
            sequence: Some(self.u),
        }
    }
}

struct TickerParser {
    id: InstrumentId,
}

impl WsParser for TickerParser {
    /// A frame that is not a touch (a subscription answer) is skipped.
    fn parse(&mut self, text: &str, local: DateTime<Utc>, clock: &ClockOffset, out: &mut Vec<MdEvent>) -> Result<(), String> {
        let Ok(t) = serde_json::from_str::<RawTicker>(text) else { return Ok(()) };
        let top = t.top();
        let ts_exchange = clock.exchange_time(local);
        out.push(MdEvent { instrument: self.id.clone(), ts_exchange, ts_local: local, payload: MdPayload::Book(top) });
        Ok(())
    }
}

/// Turns what one feed publishes into events of one instrument.
struct Relay {
    id: InstrumentId,
    streams: HashSet<Stream>,
    clock: Arc<ClockOffset>,
    sequence: Option<u64>,
    /// Update id of the last touch forwarded, from the book or the ticker.
    touch: Option<u64>,
}

impl Relay {
    const fn new(id: InstrumentId, streams: HashSet<Stream>, clock: Arc<ClockOffset>) -> Self {
        Self { id, streams, clock, sequence: None, touch: None }
    }

    /// Takes `update` as the touch when it is newer than the last one.
    fn claim(&mut self, update: u64) -> bool {
        if self.touch.is_some_and(|last| update <= last) {
            return false;
        }
        self.touch = Some(update);
        true
    }

    fn event(&self, ts_exchange: DateTime<Utc>, ts_local: DateTime<Utc>, payload: MdPayload) -> MdEvent {
        MdEvent { instrument: self.id.clone(), ts_exchange, ts_local, payload }
    }

    /// One gap per wanted stream.
    fn gaps(&self, reason: &str, local: DateTime<Utc>) -> Vec<MdEvent> {
        SUPPORTED
            .into_iter()
            .filter(|s| self.streams.contains(s))
            .map(|stream| {
                let gap = StreamGap { stream, reason: reason.to_string() };
                self.event(self.clock.exchange_time(local), local, MdPayload::Gap(gap))
            })
            .collect()
    }

    /// The book (all levels the feed publishes) and its top. A sequence that
    /// does not advance means the feed started a new connection: gap first.
    fn on_book(&mut self, book: Orderbook) -> Vec<MdEvent> {
        // The feeds stamp a book with the host time of its last update.
        let local = book.timestamp;
        let back = self.sequence.is_some_and(|last| book.sequence <= last);
        self.sequence = Some(book.sequence);
        let mut out = if back {
            // The ids started over, the touch with them.
            self.touch = None;
            self.gaps("feed reconnected", local)
        } else {
            Vec::new()
        };
        let ts = self.clock.exchange_time(local);
        if self.streams.contains(&Stream::Bbo) {
            if let (Some(b), Some(a)) = (book.bids.first(), book.asks.first()) {
                let bbo = Bbo { bid: b.price, bid_size: b.size, ask: a.price, ask_size: a.size };
                if self.claim(book.sequence) {
                    out.push(self.event(ts, local, MdPayload::Bbo(bbo)));
                }
            }
        }
        if self.streams.contains(&Stream::Book) {
            let snapshot = BookSnapshot { bids: book.bids, asks: book.asks, sequence: Some(book.sequence) };
            out.push(self.event(ts, local, MdPayload::Book(snapshot)));
        }
        out
    }

    /// A touch of the ticker socket, unless the touch is already newer.
    fn on_tick(&mut self, tick: MdEvent) -> Option<MdEvent> {
        let MdPayload::Book(top) = tick.payload else { return None };
        let (Some(b), Some(a), Some(update)) = (top.bids.first(), top.asks.first(), top.sequence) else { return None };
        if !self.streams.contains(&Stream::Bbo) || !self.claim(update) {
            return None;
        }
        let bbo = Bbo { bid: b.price, bid_size: b.size, ask: a.price, ask_size: a.size };
        Some(self.event(tick.ts_exchange, tick.ts_local, MdPayload::Bbo(bbo)))
    }

    fn on_trade(&self, trade: Trade, local: DateTime<Utc>) -> Option<MdEvent> {
        self.streams.contains(&Stream::Trades).then(|| {
            let print = TradePrint { price: trade.price, qty: trade.size, aggressor: trade.side, trade_id: trade.trade_id };
            self.event(trade.timestamp, local, MdPayload::Trade(print))
        })
    }

    /// The feed lost its session and says so: what it published before goes out first, then one gap per stream. The
    /// next book starts over.
    fn on_lost(
        &mut self,
        reason: &str,
        books: &mut broadcast::Receiver<Orderbook>,
        trades: &mut broadcast::Receiver<Trade>,
    ) -> Vec<MdEvent> {
        let mut out = Vec::new();
        while let Ok(book) = books.try_recv() {
            out.extend(self.on_book(book));
        }
        while let Ok(trade) = trades.try_recv() {
            out.extend(self.on_trade(trade, Utc::now()));
        }
        out.extend(self.gaps(reason, Utc::now()));
        (self.sequence, self.touch) = (None, None);
        out
    }

    /// Forwards until the consumer is gone.
    async fn pump(
        mut self,
        (mut books, mut trades): (broadcast::Receiver<Orderbook>, broadcast::Receiver<Trade>),
        mut ticks: Option<mpsc::Receiver<MdEvent>>,
        silence: Duration,
        tx: mpsc::Sender<MdEvent>,
    ) {
        // Armed by a book, so each silence is reported once.
        let mut deadline: Option<tokio::time::Instant> = None;
        loop {
            let quiet = async move {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            let out = tokio::select! {
                () = tx.closed() => return,
                book = books.recv() => match book {
                    Ok(b) => {
                        deadline = Some(tokio::time::Instant::now() + silence);
                        self.on_book(b)
                    }
                    Err(RecvError::Lagged(n)) => self.gaps(&format!("{n} books dropped"), Utc::now()),
                    Err(RecvError::Closed) => return,
                },
                trade = trades.recv() => match trade {
                    Ok(t) => self.on_trade(t, Utc::now()).into_iter().collect(),
                    Err(RecvError::Lagged(n)) => self.gaps(&format!("{n} trades dropped"), Utc::now()),
                    Err(RecvError::Closed) => return,
                },
                tick = next_tick(ticks.as_mut()) => match tick {
                    Some(MdEvent { payload: MdPayload::Gap(gap), .. }) => {
                        // Reported: the silence after it is the same outage.
                        deadline = None;
                        self.on_lost(&gap.reason, &mut books, &mut trades)
                    }
                    Some(t) => self.on_tick(t).into_iter().collect(),
                    None => {
                        // The ticker task is gone; the depth top goes on alone.
                        ticks = None;
                        Vec::new()
                    }
                },
                () = quiet => {
                    deadline = None;
                    self.gaps("no books", Utc::now())
                }
            };
            for ev in out {
                if tx.send(ev).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// The next touch of the ticker socket; never, without one.
async fn next_tick(ticks: Option<&mut mpsc::Receiver<MdEvent>>) -> Option<MdEvent> {
    match ticks {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

// ---------- REST metadata ----------

/// Kraken's REST time has whole seconds, too coarse for a clock offset; the
/// answer to a WS ping has microseconds. [`measure_clock`] takes the result as
/// the time in the middle of the call, so the connecting part is taken off.
async fn kraken_time() -> Result<DateTime<Utc>, String> {
    let started = Utc::now();
    let (mut ws, _) = tokio_tungstenite::connect_async(KRAKEN_WS).await.map_err(|e| format!("connect: {e}"))?;
    let connecting = Utc::now() - started;
    ws.send(Message::Text(r#"{"method":"ping"}"#.into())).await.map_err(|e| format!("ping: {e}"))?;
    while let Some(msg) = ws.next().await {
        let Message::Text(text) = msg.map_err(|e| format!("read: {e}"))? else { continue };
        // The connection opens with a status message.
        let time = serde_json::from_str(&text).ok().and_then(|v| parse_time(Venue::Kraken, &v));
        if let Some(time) = time {
            return Ok(time - connecting / 2);
        }
    }
    Err("closed before the pong".into())
}

fn parse_time(venue: Venue, v: &serde_json::Value) -> Option<DateTime<Utc>> {
    let ms = match venue {
        Venue::Binance => v.get("serverTime")?.as_i64()?,
        Venue::Coinbase => v.get("epochMillis")?.as_str()?.parse().ok()?,
        Venue::Kraken => return v.get("time_in")?.as_str()?.parse().ok(),
    };
    DateTime::from_timestamp_millis(ms)
}

fn parse_instruments(venue: Venue, id: &VenueId, v: serde_json::Value) -> Result<Vec<Instrument>, String> {
    let bad = |e: serde_json::Error| format!("instruments: {e}");
    let rows = match venue {
        Venue::Binance => serde_json::from_value::<BinanceInfo>(v).map_err(bad)?.symbols.into_iter().filter_map(binance_row).collect(),
        Venue::Coinbase => serde_json::from_value::<CoinbaseProducts>(v).map_err(bad)?.products.into_iter().filter_map(coinbase_row).collect(),
        Venue::Kraken => {
            let pairs = serde_json::from_value::<KrakenPairs>(v).map_err(bad)?;
            pairs.result.values().filter_map(kraken_row).collect::<Vec<Row>>()
        }
    };
    Ok(rows.into_iter().filter_map(|r| r.into_instrument(id)).collect())
}

/// What the three venues have in common.
struct Row {
    /// The spelling the WS feed subscribes with.
    symbol: String,
    base: String,
    quote: String,
    tick: Decimal,
    lot: Decimal,
    min_notional: Option<Decimal>,
    trading: bool,
}

impl Row {
    fn into_instrument(self, venue: &VenueId) -> Option<Instrument> {
        if self.tick <= Decimal::ZERO || self.lot <= Decimal::ZERO {
            return None;
        }
        Some(Instrument {
            id: InstrumentId::new(venue.clone(), self.symbol, Kind::Spot).ok()?,
            settle: self.quote.clone(),
            base: self.base,
            quote: self.quote,
            tick_size: self.tick.normalize(),
            lot_size: self.lot.normalize(),
            min_notional: self.min_notional.map(|m| m.normalize()),
            contract_size: Decimal::ONE,
            funding_interval_h: None,
            status: if self.trading { InstrumentStatus::Trading } else { InstrumentStatus::Halted },
            listed_at: None,
        })
    }
}

fn binance_row(s: BinanceSymbol) -> Option<Row> {
    let filter = |kind: &str| s.filters.iter().find(|f| f.filter_type == kind);
    let tick = filter("PRICE_FILTER")?.tick_size?;
    let lot = filter("LOT_SIZE")?.step_size?;
    let min_notional = filter("NOTIONAL").or_else(|| filter("MIN_NOTIONAL")).and_then(|f| f.min_notional);
    let trading = s.status == "TRADING";
    Some(Row { symbol: s.symbol, base: s.base_asset, quote: s.quote_asset, tick, lot, min_notional, trading })
}

fn coinbase_row(p: CoinbaseProduct) -> Option<Row> {
    let trading = p.status == "online" && !(p.trading_disabled || p.is_disabled || p.cancel_only || p.view_only);
    Some(Row {
        symbol: p.product_id,
        base: p.base_currency_id,
        quote: p.quote_currency_id,
        tick: p.price_increment?,
        lot: p.base_increment?,
        min_notional: p.quote_min_size,
        trading,
    })
}

/// REST says `XBT` and `XDG` where the WS v2 feed says `BTC` and `DOGE`.
fn kraken_asset(name: &str) -> &str {
    match name {
        "XBT" => "BTC",
        "XDG" => "DOGE",
        other => other,
    }
}

fn kraken_row(p: &KrakenPair) -> Option<Row> {
    let (base, quote) = p.wsname.as_deref()?.split_once('/')?;
    let (base, quote) = (kraken_asset(base), kraken_asset(quote));
    Some(Row {
        symbol: format!("{base}/{quote}"),
        base: base.to_string(),
        quote: quote.to_string(),
        tick: p.tick_size?,
        lot: step_from_precision(p.lot_decimals),
        min_notional: p.costmin,
        trading: p.status == "online",
    })
}

#[derive(Deserialize)]
struct BinanceInfo {
    symbols: Vec<BinanceSymbol>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BinanceSymbol {
    symbol: String,
    status: String,
    base_asset: String,
    quote_asset: String,
    filters: Vec<BinanceFilter>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BinanceFilter {
    filter_type: String,
    #[serde(default, deserialize_with = "de_dec_opt")]
    tick_size: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    step_size: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    min_notional: Option<Decimal>,
}

#[derive(Deserialize)]
struct CoinbaseProducts {
    products: Vec<CoinbaseProduct>,
}

#[derive(Deserialize)]
#[allow(clippy::struct_excessive_bools)] // the venue's flags
struct CoinbaseProduct {
    product_id: String,
    base_currency_id: String,
    quote_currency_id: String,
    #[serde(default, deserialize_with = "de_dec_opt")]
    price_increment: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    base_increment: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    quote_min_size: Option<Decimal>,
    #[serde(default)]
    status: String,
    #[serde(default)]
    trading_disabled: bool,
    #[serde(default)]
    is_disabled: bool,
    #[serde(default)]
    cancel_only: bool,
    #[serde(default)]
    view_only: bool,
}

#[derive(Deserialize)]
struct KrakenPairs {
    result: std::collections::BTreeMap<String, KrakenPair>,
}

#[derive(Deserialize)]
struct KrakenPair {
    #[serde(default)]
    wsname: Option<String>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    tick_size: Option<Decimal>,
    lot_decimals: u32,
    #[serde(default, deserialize_with = "de_dec_opt")]
    costmin: Option<Decimal>,
    #[serde(default)]
    status: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::{Level, Side};

    // Trimmed from the public endpoints, 2026-12-12.
    const BINANCE: &str = r#"{"symbols":[{"symbol":"ETHUSDT","status":"TRADING","baseAsset":"ETH","quoteAsset":"USDT","filters":[
        {"filterType":"PRICE_FILTER","tickSize":"0.01000000"},{"filterType":"LOT_SIZE","stepSize":"0.00001000"},
        {"filterType":"NOTIONAL","minNotional":"5.00000000"}]}]}"#;
    const COINBASE: &str = r#"{"products":[{"product_id":"ETH-USDT","base_increment":"0.00000001","quote_increment":"0.01",
        "quote_min_size":"1","status":"online","trading_disabled":false,"is_disabled":false,"cancel_only":false,
        "view_only":false,"price_increment":"0.01","base_currency_id":"ETH","quote_currency_id":"USDT"},
        {"product_id":"OLD-USD","base_increment":"1","price_increment":"0.1","status":"delisted","base_currency_id":"OLD",
        "quote_currency_id":"USD"}]}"#;
    const KRAKEN: &str = r#"{"error":[],"result":{"XBTUSDT":{"wsname":"XBT/USDT","lot_decimals":8,"tick_size":"0.1",
        "costmin":"0.5","status":"online"}}}"#;

    fn parse(venue: Venue, raw: &str) -> Vec<Instrument> {
        let id = VenueId::new(venue_name(venue)).unwrap();
        parse_instruments(venue, &id, serde_json::from_str(raw).unwrap()).unwrap()
    }

    fn row(i: &Instrument) -> (String, Decimal, Decimal, Option<Decimal>, InstrumentStatus) {
        (i.id.to_string(), i.tick_size, i.lot_size, i.min_notional, i.status)
    }

    #[test]
    fn should_read_tick_lot_and_min_notional_of_each_venue() {
        let trading = InstrumentStatus::Trading;
        let b = parse(Venue::Binance, BINANCE);
        assert_eq!(row(&b[0]), ("binance_spot:ETHUSDT:spot".into(), dec!(0.01), dec!(0.00001), Some(dec!(5)), trading));
        let c = parse(Venue::Coinbase, COINBASE);
        assert_eq!(row(&c[0]), ("coinbase_spot:ETH-USDT:spot".into(), dec!(0.01), dec!(0.00000001), Some(dec!(1)), trading));
        assert_eq!(c[1].status, InstrumentStatus::Halted);
        let k = parse(Venue::Kraken, KRAKEN);
        assert_eq!(row(&k[0]), ("kraken_spot:BTC/USDT:spot".into(), dec!(0.1), dec!(0.00000001), Some(dec!(0.5)), trading));
        assert_eq!((k[0].base.as_str(), k[0].quote.as_str()), ("BTC", "USDT"));
    }

    #[test]
    fn should_read_each_server_time() {
        let at = |v, raw: &str| parse_time(v, &serde_json::from_str(raw).unwrap()).unwrap().timestamp_millis();
        assert_eq!(at(Venue::Binance, r#"{"serverTime":1797111785879}"#), 1_797_111_785_879);
        assert_eq!(at(Venue::Coinbase, r#"{"epochMillis":"1797111787236"}"#), 1_797_111_787_236);
        let pong = r#"{"method":"pong","time_in":"2026-12-12T21:43:07.236123Z","time_out":"2026-12-12T21:43:07.236150Z"}"#;
        assert_eq!(at(Venue::Kraken, pong), 1_797_111_787_236);
        let status = serde_json::json!({ "channel": "status", "type": "update", "data": [] });
        assert_eq!(parse_time(Venue::Kraken, &status), None);
    }

    /// The port must pay what `paper.fees` of `config.yaml` charges the `bot`.
    #[test]
    fn should_have_the_fees_of_the_bot_for_each_venue() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
        let all = crate::platform::fees::load_dir(&dir).unwrap();
        for (venue, tier, maker, taker) in [
            (Venue::Binance, "retail_bnb", dec!(7.5), dec!(7.5)),
            (Venue::Coinbase, "retail", dec!(25), dec!(50)),
            (Venue::Kraken, "retail", dec!(40), dec!(80)),
        ] {
            let r = all[venue_name(venue)].rates("ETHUSDT", tier).unwrap();
            assert_eq!((r.maker_bps, r.taker_bps), (maker, taker), "{venue}");
        }
    }

    fn id(venue: Venue) -> InstrumentId {
        InstrumentId::new(VenueId::new(venue_name(venue)).unwrap(), "ETH", Kind::Spot).unwrap()
    }

    fn relay(venue: Venue, streams: &[Stream]) -> Relay {
        Relay::new(id(venue), streams.iter().copied().collect(), Arc::new(ClockOffset::new()))
    }

    fn book(venue: Venue, sequence: u64) -> Orderbook {
        Orderbook {
            venue,
            bids: vec![Level::new(dec!(99), dec!(1)), Level::new(dec!(98), dec!(2))],
            asks: vec![Level::new(dec!(101), dec!(3))],
            timestamp: Utc::now(),
            sequence,
        }
    }

    fn print(venue: Venue, side: Side) -> Trade {
        let timestamp = DateTime::from_timestamp_millis(1_000).unwrap();
        Trade { trade_id: "7".into(), venue, side, size: dec!(2), price: dec!(99), timestamp, is_our_fill: false }
    }

    fn kinds(events: &[MdEvent]) -> Vec<String> {
        events
            .iter()
            .map(|e| match &e.payload {
                MdPayload::Gap(g) => format!("gap {}", g.stream),
                _ => e.stream().unwrap().to_string(),
            })
            .collect()
    }

    /// The feeds already give the taker side (Coinbase's maker side is flipped
    /// there, tested in `market_data::coinbase`); the relay must keep it.
    #[test]
    fn should_keep_the_aggressor_side_of_every_venue() {
        for venue in Venue::ALL {
            for side in [Side::Buy, Side::Sell] {
                let local = Utc::now();
                let ev = relay(venue, &SUPPORTED).on_trade(print(venue, side), local).unwrap();
                assert_eq!(ev.instrument, id(venue));
                assert_eq!((ev.ts_exchange.timestamp_millis(), ev.ts_local), (1_000, local));
                let want = TradePrint { price: dec!(99), qty: dec!(2), aggressor: side, trade_id: "7".into() };
                assert_eq!(ev.payload, MdPayload::Trade(want), "{venue}");
            }
        }
    }

    #[test]
    fn should_publish_the_whole_book_and_its_top() {
        let out = relay(Venue::Binance, &SUPPORTED).on_book(book(Venue::Binance, 5));
        assert_eq!(kinds(&out), ["bbo", "book"]);
        assert_eq!(out[0].payload, MdPayload::Bbo(Bbo { bid: dec!(99), bid_size: dec!(1), ask: dec!(101), ask_size: dec!(3) }));
        let MdPayload::Book(b) = &out[1].payload else { panic!("{out:?}") };
        assert_eq!((b.bids.len(), b.asks.len(), b.sequence), (2, 1, Some(5)));
    }

    #[test]
    fn should_emit_a_gap_when_the_sequence_goes_back() {
        let mut r = relay(Venue::Kraken, &[Stream::Book, Stream::Trades]);
        assert_eq!(kinds(&r.on_book(book(Venue::Kraken, 1))), ["book"]);
        assert_eq!(kinds(&r.on_book(book(Venue::Kraken, 2))), ["book"]);
        assert_eq!(kinds(&r.on_book(book(Venue::Kraken, 1))), ["gap book", "gap trades", "book"]);
    }

    #[test]
    fn should_give_only_the_wanted_streams() {
        let mut r = relay(Venue::Coinbase, &[Stream::Trades]);
        assert!(r.on_book(book(Venue::Coinbase, 1)).is_empty());
        assert!(r.on_trade(print(Venue::Coinbase, Side::Buy), Utc::now()).is_some());
        let r = relay(Venue::Coinbase, &[Stream::Book]);
        assert!(r.on_trade(print(Venue::Coinbase, Side::Buy), Utc::now()).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn should_report_a_silent_feed_once_and_stop_with_the_consumer() {
        let (bus, _, _) = Bus::new();
        let feeds = (bus.subscribe_orderbook(), bus.subscribe_trades());
        let (tx, mut rx) = mpsc::channel(16);
        let pump = tokio::spawn(relay(Venue::Binance, &[Stream::Book]).pump(feeds, None, BINANCE_SILENCE, tx));
        bus.orderbook_tx.send(book(Venue::Binance, 1)).unwrap();
        let first = rx.recv().await.unwrap();
        let second = rx.recv().await.unwrap();
        assert_eq!(kinds(&[first, second]), ["book", "gap book"]);
        tokio::time::sleep(Duration::from_mins(1)).await;
        assert!(rx.try_recv().is_err(), "one gap per silence");
        drop(rx);
        pump.await.unwrap();
    }

    // ---------- fast touch (F3-28) ----------

    /// BTCUSDT on one combined socket in arrival order, 2026-12-15 03:25:53Z,
    /// 2 s cut from `research/latency/record` (`t`: raw `bookTicker`; `k`: top of
    /// the depth book rebuilt from the snapshot after that `depth@100ms` batch).
    /// Both orders happen in it: 2 depth tops older than a ticker already
    /// received, 40 tickers older than a depth top already received.
    const RECORDED: &str = include_str!("testdata/binance_spot_touch.jsonl");

    fn tick(raw: &str) -> MdEvent {
        let mut out = Vec::new();
        TickerParser { id: id(Venue::Binance) }.parse(raw, Utc::now(), &ClockOffset::new(), &mut out).unwrap();
        assert_eq!(out.len(), 1, "{raw}");
        out.remove(0)
    }

    fn ticker(u: u64, bid: Decimal) -> String {
        format!(r#"{{"u":{u},"s":"ETHUSDT","b":"{bid}","B":"1","a":"101","A":"3"}}"#)
    }

    fn depth_top(sequence: u64, bid: Decimal) -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: vec![Level::new(bid, dec!(1))],
            asks: vec![Level::new(dec!(101), dec!(3))],
            timestamp: Utc::now(),
            sequence,
        }
    }

    fn bids(events: &[MdEvent]) -> Vec<Decimal> {
        events.iter().filter_map(|e| if let MdPayload::Bbo(b) = e.payload { Some(b.bid) } else { None }).collect()
    }

    #[test]
    fn should_read_a_recorded_ticker_as_a_one_level_book_with_its_update_id() {
        let raw = r#"{"u":105354989931,"s":"BTCUSDT","b":"45347.27000000","B":"0.30494000","a":"45347.28000000","A":"1.27907000"}"#;
        let ev = tick(raw);
        assert_eq!(ev.instrument, id(Venue::Binance));
        let MdPayload::Book(b) = ev.payload else { panic!("{ev:?}") };
        assert_eq!(b.sequence, Some(105_354_989_931));
        assert_eq!((b.bids[0].price, b.bids[0].size), (dec!(45347.27), dec!(0.30494)));
        assert_eq!((b.asks[0].price, b.asks[0].size), (dec!(45347.28), dec!(1.27907)));
        let mut out = Vec::new();
        let mut p = TickerParser { id: id(Venue::Binance) };
        p.parse(r#"{"result":null,"id":1}"#, Utc::now(), &ClockOffset::new(), &mut out).unwrap();
        p.parse("not json", Utc::now(), &ClockOffset::new(), &mut out).unwrap();
        assert!(out.is_empty());
    }

    /// The check of F3-28: over the recorded streams the touch never goes back
    /// in update id, each forwarded touch is the one of its source, and the
    /// book is published whole as before.
    #[test]
    fn should_never_move_the_touch_back_in_update_id_on_recorded_streams() {
        let mut relay = relay(Venue::Binance, &SUPPORTED);
        let (mut forwarded, mut books, mut stale_books, mut stale_ticks) = (0, 0, 0, 0);
        let mut last: Option<u64> = None;
        for line in RECORDED.lines() {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            let (out, update, want) = if let Some(raw) = line.get("t") {
                let update = raw["u"].as_u64().unwrap();
                let want = (raw["b"].as_str().unwrap().parse().unwrap(), raw["A"].as_str().unwrap().parse().unwrap());
                let out: Vec<MdEvent> = relay.on_tick(tick(&raw.to_string())).into_iter().collect();
                stale_ticks += usize::from(out.is_empty());
                (out, update, want)
            } else {
                let top = &line["k"];
                let update = top["u"].as_u64().unwrap();
                let level = |side: &str| {
                    let pair = &top[side];
                    Level::new(pair[0].as_str().unwrap().parse().unwrap(), pair[1].as_str().unwrap().parse().unwrap())
                };
                let (bid, ask) = (level("b"), level("a"));
                let book =
                    Orderbook { venue: Venue::Binance, bids: vec![bid], asks: vec![ask], timestamp: Utc::now(), sequence: update };
                let out = relay.on_book(book);
                books += 1;
                assert_eq!(kinds(&out).last().map(String::as_str), Some("book"), "the book always goes out");
                stale_books += usize::from(out.len() == 1);
                (out, update, (bid.price, ask.size))
            };
            for ev in out.iter().filter(|e| matches!(e.payload, MdPayload::Bbo(_))) {
                let MdPayload::Bbo(b) = ev.payload else { unreachable!() };
                assert!(last.is_none_or(|prev| update > prev), "touch went back: {last:?} -> {update}");
                assert_eq!((b.bid, b.ask_size), want);
                last = Some(update);
                forwarded += 1;
            }
        }
        assert_eq!((books, stale_books, stale_ticks), (20, 2, 40), "the cut holds both orders");
        assert_eq!(forwarded, RECORDED.lines().count() - stale_books - stale_ticks);
    }

    #[test]
    fn should_let_neither_an_old_book_nor_an_old_ticker_overwrite_the_touch() {
        let mut r = relay(Venue::Binance, &SUPPORTED);
        assert!(r.on_tick(tick(&ticker(10, dec!(99)))).is_some());
        // Depth batch of id 8 after the ticker of id 10: book yes, touch no.
        assert_eq!(kinds(&r.on_book(depth_top(8, dec!(98)))), ["book"]);
        // The same id again from the depth is no news either.
        assert_eq!(kinds(&r.on_book(depth_top(10, dec!(99)))), ["book"]);
        assert_eq!(bids(&r.on_book(depth_top(12, dec!(97)))), [dec!(97)]);
        assert!(r.on_tick(tick(&ticker(11, dec!(99)))).is_none(), "late ticker");
        assert!(r.on_tick(tick(&ticker(12, dec!(99)))).is_none(), "same id");
        assert_eq!(r.on_tick(tick(&ticker(13, dec!(96)))).map(|e| bids(&[e])), Some(vec![dec!(96)]));
    }

    #[test]
    fn should_start_the_touch_over_when_the_depth_ids_start_over() {
        let mut r = relay(Venue::Binance, &[Stream::Bbo]);
        assert_eq!(bids(&r.on_book(depth_top(100, dec!(99)))), [dec!(99)]);
        assert!(r.on_tick(tick(&ticker(90, dec!(98)))).is_none());
        assert_eq!(kinds(&r.on_book(depth_top(50, dec!(97)))), ["gap bbo", "bbo"]);
        assert_eq!(r.on_tick(tick(&ticker(60, dec!(96)))).map(|e| bids(&[e])), Some(vec![dec!(96)]));
    }

    #[test]
    fn should_give_no_ticker_touch_to_who_did_not_ask_for_the_touch() {
        let mut r = relay(Venue::Binance, &[Stream::Book, Stream::Trades]);
        assert!(r.on_tick(tick(&ticker(10, dec!(99)))).is_none());
        assert_eq!(kinds(&r.on_book(depth_top(8, dec!(98)))), ["book"]);
        assert!(!ConnectorConfig::default().fast_bbo, "off unless asked for");
    }

    #[test]
    fn should_not_fall_back_to_json_when_sbe_is_configured_for_binance_spot() {
        let sbe = ConnectorConfig { spot_md: SpotMdFormat::Sbe, ..ConnectorConfig::default() };
        // Only Binance has the format; the other spot venues ignore it.
        assert!(LegacySpot::new(Venue::Kraken, sbe.clone()).is_ok());
        assert!(LegacySpot::new(Venue::Coinbase, sbe.clone()).is_ok());
        // JSON stays the default, builds everywhere and needs no key.
        assert!(LegacySpot::new(Venue::Binance, ConnectorConfig::default()).is_ok());
        #[cfg(not(feature = "sbe"))]
        {
            let e = LegacySpot::new(Venue::Binance, sbe).map(|_| ()).unwrap_err().to_string();
            assert!(e.contains("--features sbe"), "{e}");
        }
        #[cfg(feature = "sbe")]
        {
            for missing in [None, Some(String::new()), Some("  ".into())] {
                let e = sbe_source(Venue::Binance, &sbe, |_| missing.clone()).unwrap_err().to_string();
                assert!(e.contains("BINANCE_SBE_API_KEY") && e.contains("json"), "{e}");
            }
            // The same at startup, on a machine without the key.
            if std::env::var_os("BINANCE_SBE_API_KEY").is_none() {
                assert!(LegacySpot::new(Venue::Binance, sbe.clone()).is_err());
            }
            let e = sbe_source(Venue::Binance, &sbe, |_| Some("secret\nvalue".into())).unwrap_err().to_string();
            assert!(e.contains("BINANCE_SBE_API_KEY") && !e.contains("secret"), "{e}");
            let source = sbe_source(Venue::Binance, &sbe, |_| Some("secretvalue".into())).unwrap().expect("sbe source");
            assert!(!format!("{source:?}").contains("secretvalue"));
            assert!(sbe_source(Venue::Binance, &ConnectorConfig::default(), |_| None).unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn should_pump_ticker_touches_next_to_the_book() {
        let (bus, _, _) = Bus::new();
        let feeds = (bus.subscribe_orderbook(), bus.subscribe_trades());
        let (tick_tx, ticks) = mpsc::channel(4);
        let (tx, mut rx) = mpsc::channel(16);
        let pump = tokio::spawn(relay(Venue::Binance, &SUPPORTED).pump(feeds, Some(ticks), BINANCE_SILENCE, tx));
        tick_tx.send(tick(&ticker(10, dec!(99)))).await.unwrap();
        assert_eq!(bids(&[rx.recv().await.unwrap()]), [dec!(99)]);
        bus.orderbook_tx.send(depth_top(9, dec!(98))).unwrap();
        assert_eq!(kinds(&[rx.recv().await.unwrap()]), ["book"]);
        // The ticker task ending leaves the depth top as the touch.
        drop(tick_tx);
        bus.orderbook_tx.send(depth_top(11, dec!(97))).unwrap();
        let (a, b) = (rx.recv().await.unwrap(), rx.recv().await.unwrap());
        assert_eq!(kinds(&[a.clone(), b]), ["bbo", "book"]);
        assert_eq!(bids(&[a]), [dec!(97)]);
        drop(rx);
        bus.orderbook_tx.send(depth_top(12, dec!(97))).unwrap();
        pump.await.unwrap();
    }

    /// Public endpoints only, the fast touch on:
    /// `cargo test -p bot_core --lib platform::connectors::legacy_spot::tests::live_fast_bbo -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "live network"]
    async fn live_fast_bbo() {
        let md = LegacySpot::new(Venue::Binance, ConnectorConfig { fast_bbo: true, ..ConnectorConfig::default() }).unwrap();
        let sub = Subscription { instruments: vec![InstrumentId::new(VenueId::new("binance_spot").unwrap(), "BTCUSDT", Kind::Spot).unwrap()], streams: vec![Stream::Bbo] };
        let mut rx = md.subscribe(sub).await.unwrap();
        let mut n = 0;
        let until = tokio::time::Instant::now() + Duration::from_secs(10);
        while let Ok(Some(ev)) = tokio::time::timeout_at(until, rx.recv()).await {
            n += usize::from(matches!(ev.payload, MdPayload::Bbo(_)));
        }
        println!("{n} touches in 10 s (depth alone: about 100)");
        assert!(n > 100, "{n}");
    }

    #[tokio::test]
    async fn should_reject_instruments_of_another_venue() {
        let md = LegacySpot::new(Venue::Kraken, ConnectorConfig::default()).unwrap();
        let sub = Subscription { instruments: vec![id(Venue::Binance)], streams: vec![Stream::Book] };
        assert!(md.subscribe(sub).await.is_err());
    }

    /// Public endpoints only:
    /// `cargo test -p bot_core --lib platform::connectors::legacy_spot -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "live network"]
    async fn live_smoke() {
        // USD on Coinbase and Kraken: their USDT pairs can go a minute without a print.
        for (venue, symbol) in [(Venue::Binance, "ETHUSDT"), (Venue::Coinbase, "BTC-USD"), (Venue::Kraken, "BTC/USD")] {
            let md = LegacySpot::new(venue, ConnectorConfig::default()).unwrap();
            super::super::smoke::run(&md, &[symbol], 60, true).await;
        }
    }

    /// The whole catalog of each venue inside the default timeout.
    #[tokio::test]
    #[ignore = "live network"]
    async fn live_catalogs_load_inside_the_timeout() {
        for (venue, symbol) in [(Venue::Binance, "ETHUSDT"), (Venue::Coinbase, "ETH-USD"), (Venue::Kraken, "ETH/USD")] {
            let md = LegacySpot::new(venue, ConnectorConfig::default()).unwrap();
            let t = std::time::Instant::now();
            let list = md.instruments().await;
            println!("{venue:?}: {:?}, {:?} instruments", t.elapsed(), list.as_ref().map(Vec::len));
            assert!(list.unwrap().iter().any(|i| i.id.symbol == symbol && i.status == InstrumentStatus::Trading), "{symbol}");
        }
    }
}
