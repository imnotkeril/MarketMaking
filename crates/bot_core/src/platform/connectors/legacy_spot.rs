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
use shared_core::types::{BotError, Orderbook, Trade, Venue};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tracing::warn;

use super::gate::spot_symbols;
use super::spot::step_from_precision;
use super::{
    de_dec_opt, get_json, http_client, measure_clock, requested, spawn_clock_task, venue_err, ClockOffset,
    ConnectorConfig, TimeSource,
};
use crate::bus::Bus;
use crate::config::ReconnectConfig;
use crate::market_data;

const SUPPORTED: [Stream; 3] = [Stream::Book, Stream::Bbo, Stream::Trades];

const BINANCE_REST: &str = "https://api.binance.com/api/v3";
const COINBASE_REST: &str = "https://api.coinbase.com/api/v3/brokerage";
const KRAKEN_REST: &str = "https://api.kraken.com/0/public";
const KRAKEN_WS: &str = "wss://ws.kraken.com/v2";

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
}

impl LegacySpot {
    /// # Errors
    /// HTTP client construction failure.
    pub fn new(venue: Venue, cfg: ConnectorConfig) -> Result<Self, BotError> {
        let inner = Inner {
            spot: venue,
            venue: VenueId::new(venue_name(venue))?,
            http: http_client(&cfg)?,
            clock: Arc::new(ClockOffset::new()),
            cfg,
        };
        Ok(Self { inner: Arc::new(inner) })
    }
}

#[async_trait]
impl TimeSource for Inner {
    async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError> {
        let url = match self.spot {
            Venue::Binance => format!("{BINANCE_REST}/time"),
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
            Venue::Binance => format!("{BINANCE_REST}/exchangeInfo?showPermissionSets=false"),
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
        for id in ids {
            // A print carries no symbol: one bus per instrument.
            let (bus, _, _) = Bus::new();
            let feeds = (bus.subscribe_orderbook(), bus.subscribe_trades());
            let feed = spawn_feed(i.spot, bus.clone(), id.symbol.clone(), &i.cfg);
            let relay = Relay::new(id, streams.clone(), Arc::clone(&i.clock));
            let tx = tx.clone();
            tokio::spawn(async move {
                relay.pump(feeds, silence, tx).await;
                bus.shutdown.store(true, Ordering::Relaxed);
                feed.abort();
            });
        }
        Ok(rx)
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

/// Turns what one feed publishes into events of one instrument.
struct Relay {
    id: InstrumentId,
    streams: HashSet<Stream>,
    clock: Arc<ClockOffset>,
    sequence: Option<u64>,
}

impl Relay {
    const fn new(id: InstrumentId, streams: HashSet<Stream>, clock: Arc<ClockOffset>) -> Self {
        Self { id, streams, clock, sequence: None }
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
        let mut out = if back { self.gaps("feed reconnected", local) } else { Vec::new() };
        let ts = self.clock.exchange_time(local);
        if self.streams.contains(&Stream::Bbo) {
            if let (Some(b), Some(a)) = (book.bids.first(), book.asks.first()) {
                let bbo = Bbo { bid: b.price, bid_size: b.size, ask: a.price, ask_size: a.size };
                out.push(self.event(ts, local, MdPayload::Bbo(bbo)));
            }
        }
        if self.streams.contains(&Stream::Book) {
            let snapshot = BookSnapshot { bids: book.bids, asks: book.asks, sequence: Some(book.sequence) };
            out.push(self.event(ts, local, MdPayload::Book(snapshot)));
        }
        out
    }

    fn on_trade(&self, trade: Trade, local: DateTime<Utc>) -> Option<MdEvent> {
        self.streams.contains(&Stream::Trades).then(|| {
            let print = TradePrint { price: trade.price, qty: trade.size, aggressor: trade.side, trade_id: trade.trade_id };
            self.event(trade.timestamp, local, MdPayload::Trade(print))
        })
    }

    /// Forwards until the consumer is gone.
    async fn pump(
        mut self,
        (mut books, mut trades): (broadcast::Receiver<Orderbook>, broadcast::Receiver<Trade>),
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
        let pump = tokio::spawn(relay(Venue::Binance, &[Stream::Book]).pump(feeds, BINANCE_SILENCE, tx));
        bus.orderbook_tx.send(book(Venue::Binance, 1)).unwrap();
        let first = rx.recv().await.unwrap();
        let second = rx.recv().await.unwrap();
        assert_eq!(kinds(&[first, second]), ["book", "gap book"]);
        tokio::time::sleep(Duration::from_mins(1)).await;
        assert!(rx.try_recv().is_err(), "one gap per silence");
        drop(rx);
        pump.await.unwrap();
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
