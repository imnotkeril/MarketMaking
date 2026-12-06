//! Bybit v5 linear perps (USDT-margined), public data.
//!
//! One socket kind (`/v5/public/linear`): `orderbook.50` (snapshot + deltas,
//! kept locally, `u` must step by one), `orderbook.1` (BBO), `publicTrade`
//! (`S` = taker side), `tickers` (snapshot + partial deltas -> funding, mark,
//! OI; merged in a per-symbol cache) and `allLiquidation` (`S` = side of the
//! liquidated POSITION). Keep-alive: `{"op":"ping"}` every 20 s.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::market::{
    Bbo, BookSnapshot, Funding, Instrument, InstrumentId, InstrumentStatus, Kind, Liquidation, Mark, MarketData, MdEvent,
    MdPayload, OpenInterest, Stream, Subscription, TradePrint, VenueId,
};
use shared_core::types::{BotError, Side};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use super::{
    chunk, de_dec, de_dec_opt, de_i64_opt, event, get_json, http_client, levels, measure_clock, perp_symbols, requested,
    run_ws, spawn_clock_task, stale_for, venue_err, ClockOffset, ConnectorConfig, L2Book, TimeSource, Wanted, WsParser,
    WsSpec,
};

const REST: &str = "https://api.bybit.com";
const WS: &str = "wss://stream.bybit.com/v5/public/linear";
/// Bybit accepts at most 10 args per subscribe request.
const ARGS_PER_REQUEST: usize = 10;
const PING_EVERY: Duration = Duration::from_secs(20);
const BOOK_DEPTH: u32 = 50;

const SUPPORTED: [Stream; 7] = Stream::ALL;

/// Bybit linear perp connector (`bybit_linear`).
pub struct BybitLinear {
    inner: Arc<Inner>,
}

struct Inner {
    venue: VenueId,
    http: reqwest::Client,
    clock: Arc<ClockOffset>,
    cfg: ConnectorConfig,
}

impl BybitLinear {
    /// # Errors
    /// HTTP client construction failure.
    pub fn new(cfg: ConnectorConfig) -> Result<Self, BotError> {
        let inner = Inner { venue: VenueId::new("bybit_linear")?, http: http_client(&cfg)?, clock: Arc::new(ClockOffset::new()), cfg };
        Ok(Self { inner: Arc::new(inner) })
    }
}

#[async_trait]
impl TimeSource for Inner {
    async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError> {
        let t: ServerTime = get_json(&self.http, &self.venue, &format!("{REST}/v5/market/time")).await?;
        DateTime::from_timestamp_millis(t.time).ok_or_else(|| venue_err(&self.venue, "bad time"))
    }
    fn clock(&self) -> &ClockOffset {
        &self.clock
    }
    fn venue_id(&self) -> &VenueId {
        &self.venue
    }
}

#[async_trait]
impl MarketData for BybitLinear {
    fn venue(&self) -> &VenueId {
        &self.inner.venue
    }

    fn supported_streams(&self) -> &[Stream] {
        &SUPPORTED
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
        let i = &self.inner;
        let mut out = Vec::new();
        let mut cursor = String::new();
        for _ in 0..20 {
            let url = format!("{REST}/v5/market/instruments-info?category=linear&limit=1000&cursor={cursor}");
            let page: Envelope<InstrumentsPage> = get_json(&i.http, &i.venue, &url).await?;
            if page.ret_code != 0 {
                return Err(venue_err(&i.venue, format!("instruments-info retCode {}: {}", page.ret_code, page.ret_msg)));
            }
            out.extend(parse_instruments(&i.venue, page.result.list));
            cursor = page.result.next_page_cursor.unwrap_or_default();
            if cursor.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    async fn server_time(&self) -> Result<DateTime<Utc>, BotError> {
        self.inner.fetch_server_time().await
    }

    fn clock_offset_ms(&self) -> Option<i64> {
        self.inner.clock.get()
    }

    async fn subscribe(&self, sub: Subscription) -> Result<mpsc::Receiver<MdEvent>, BotError> {
        let i = &self.inner;
        let ids = perp_symbols(&i.venue, &sub)?;
        let streams = requested(&sub, &SUPPORTED);
        let (tx, rx) = mpsc::channel(i.cfg.channel_capacity);
        if let Err(e) = measure_clock(i.as_ref()).await {
            warn!(venue = %i.venue, error = %e, "initial clock offset failed");
        }
        spawn_clock_task(Arc::clone(&self.inner), i.cfg.clock_every, tx.clone());
        for spec in ws_specs(&ids, &streams, &i.cfg) {
            let parser = BybitParser::new(&ids, streams.iter().copied(), i.cfg.book_depth);
            tokio::spawn(run_ws(spec, parser, Arc::clone(&i.clock), tx.clone(), i.cfg.clone()));
        }
        Ok(rx)
    }
}

fn ws_specs(ids: &[InstrumentId], streams: &HashSet<Stream>, cfg: &ConnectorConfig) -> Vec<WsSpec> {
    let mut topics: Vec<(String, InstrumentId, Vec<Stream>)> = Vec::new();
    for id in ids {
        let s = &id.symbol;
        if streams.contains(&Stream::Book) {
            topics.push((format!("orderbook.{BOOK_DEPTH}.{s}"), id.clone(), vec![Stream::Book]));
        }
        if streams.contains(&Stream::Bbo) {
            topics.push((format!("orderbook.1.{s}"), id.clone(), vec![Stream::Bbo]));
        }
        if streams.contains(&Stream::Trades) {
            topics.push((format!("publicTrade.{s}"), id.clone(), vec![Stream::Trades]));
        }
        let tick: Vec<Stream> =
            [Stream::Funding, Stream::Mark, Stream::OpenInterest].into_iter().filter(|x| streams.contains(x)).collect();
        if !tick.is_empty() {
            topics.push((format!("tickers.{s}"), id.clone(), tick));
        }
        if streams.contains(&Stream::Liquidations) {
            topics.push((format!("allLiquidation.{s}"), id.clone(), vec![Stream::Liquidations]));
        }
    }
    chunk(&topics, cfg.topics_per_socket)
        .into_iter()
        .enumerate()
        .map(|(n, group)| {
            let args: Vec<&str> = group.iter().map(|(t, _, _)| t.as_str()).collect();
            let subscribe = args
                .chunks(ARGS_PER_REQUEST)
                .map(|a| serde_json::json!({ "op": "subscribe", "args": a }).to_string())
                .collect();
            let covers: Vec<(InstrumentId, Stream)> =
                group.iter().flat_map(|(_, id, ss)| ss.iter().map(|s| (id.clone(), *s))).collect();
            let kinds: HashSet<Stream> = covers.iter().map(|(_, s)| *s).collect();
            WsSpec {
                label: format!("bybit_linear#{n}"),
                url: WS.to_string(),
                subscribe,
                ping: Some((PING_EVERY, r#"{"op":"ping"}"#.to_string())),
                stale_after: stale_for(&kinds, cfg),
                covers,
            }
        })
        .collect()
}

// ---------- parser ----------

/// Last known ticker fields (deltas carry only what changed).
#[derive(Debug, Default, Clone)]
struct TickerCache {
    mark: Option<Decimal>,
    index: Option<Decimal>,
    oi: Option<Decimal>,
    oi_value: Option<Decimal>,
    funding_rate: Option<Decimal>,
    next_funding: Option<i64>,
}

struct BybitParser {
    wanted: Wanted,
    depth: usize,
    /// Keyed by topic (`orderbook.50.BTCUSDT`, `orderbook.1.BTCUSDT`).
    books: HashMap<String, L2Book>,
    tickers: HashMap<String, TickerCache>,
}

impl BybitParser {
    fn new(ids: &[InstrumentId], streams: impl IntoIterator<Item = Stream>, depth: usize) -> Self {
        Self { wanted: Wanted::new(ids, streams), depth, books: HashMap::new(), tickers: HashMap::new() }
    }

    fn on_book(&mut self, frame: Frame<RawBook>, local: DateTime<Utc>, clock: &ClockOffset, out: &mut Vec<MdEvent>) -> Result<(), String> {
        let d = frame.data;
        let bbo = frame.topic.starts_with("orderbook.1.");
        let stream = if bbo { Stream::Bbo } else { Stream::Book };
        let Some(id) = self.wanted.get(&d.s, stream) else { return Ok(()) };
        let (bids, asks) = (levels(&d.b)?, levels(&d.a)?);
        let book = self.books.entry(frame.topic.clone()).or_default();
        match frame.kind.as_deref() {
            Some("snapshot") => book.replace(&bids, &asks, d.u),
            Some("delta") => match book.last_update {
                // Delta before the first snapshot: wait for the snapshot.
                None => return Ok(()),
                Some(prev) if d.u != prev + 1 => {
                    return Err(format!("{}: sequence gap u {prev} -> {}", frame.topic, d.u));
                }
                Some(_) => book.apply(&bids, &asks, d.u),
            },
            _ => return Ok(()),
        }
        let ts = Some(frame.cts.unwrap_or(frame.ts));
        if bbo {
            let (b, a) = book.top(1);
            if let (Some(b), Some(a)) = (b.first(), a.first()) {
                let p = MdPayload::Bbo(Bbo { bid: b.price, bid_size: b.size, ask: a.price, ask_size: a.size });
                out.push(event(id, ts, local, clock, p));
            }
        } else {
            let (bids, asks) = book.top(self.depth);
            out.push(event(id, ts, local, clock, MdPayload::Book(BookSnapshot { bids, asks, sequence: Some(d.seq.unwrap_or(d.u)) })));
        }
        Ok(())
    }

    fn on_ticker(&mut self, frame: Frame<RawTicker>, local: DateTime<Utc>, clock: &ClockOffset, out: &mut Vec<MdEvent>) {
        let d = frame.data;
        let Some(id) = self.wanted.by_symbol.get(&d.symbol) else { return };
        let c = self.tickers.entry(d.symbol.clone()).or_default();
        let set = |slot: &mut Option<Decimal>, v: Option<Decimal>| {
            if v.is_some() {
                *slot = v;
            }
        };
        set(&mut c.mark, d.mark_price);
        set(&mut c.index, d.index_price);
        set(&mut c.oi, d.open_interest);
        set(&mut c.oi_value, d.open_interest_value);
        set(&mut c.funding_rate, d.funding_rate);
        if d.next_funding_time.is_some() {
            c.next_funding = d.next_funding_time;
        }
        let ts = Some(frame.ts);
        let w = &self.wanted.streams;
        if w.contains(&Stream::Funding) && (d.funding_rate.is_some() || d.next_funding_time.is_some()) {
            if let Some(rate) = c.funding_rate {
                let funding_time = c.next_funding.filter(|t| *t > 0).and_then(DateTime::from_timestamp_millis);
                out.push(event(id, ts, local, clock, MdPayload::Funding(Funding { rate, funding_time, predicted: true })));
            }
        }
        if w.contains(&Stream::Mark) && (d.mark_price.is_some() || d.index_price.is_some()) {
            if let Some(mark) = c.mark {
                out.push(event(id, ts, local, clock, MdPayload::Mark(Mark { mark, index: c.index })));
            }
        }
        if w.contains(&Stream::OpenInterest) && (d.open_interest.is_some() || d.open_interest_value.is_some()) {
            if let Some(qty) = c.oi {
                out.push(event(id, ts, local, clock, MdPayload::OpenInterest(OpenInterest { qty, notional: c.oi_value })));
            }
        }
    }
}

impl WsParser for BybitParser {
    fn parse(&mut self, text: &str, local: DateTime<Utc>, clock: &ClockOffset, out: &mut Vec<MdEvent>) -> Result<(), String> {
        let head: Head = match serde_json::from_str(text) {
            Ok(h) => h,
            Err(e) => {
                debug!(error = %e, "bybit_linear: unparsed frame");
                return Ok(());
            }
        };
        let Some(topic) = head.topic else {
            if head.success == Some(false) {
                warn!(msg = %head.ret_msg.unwrap_or_default(), "bybit_linear: request rejected");
            }
            return Ok(());
        };
        let bad = |e: serde_json::Error| {
            debug!(error = %e, "bybit_linear: bad payload");
        };
        if topic.starts_with("orderbook.") {
            return match serde_json::from_str::<Frame<RawBook>>(text) {
                Ok(f) => self.on_book(f, local, clock, out),
                Err(e) => {
                    bad(e);
                    Ok(())
                }
            };
        }
        if topic.starts_with("tickers.") {
            match serde_json::from_str::<Frame<RawTicker>>(text) {
                Ok(f) => self.on_ticker(f, local, clock, out),
                Err(e) => bad(e),
            }
        } else if topic.starts_with("publicTrade.") {
            match serde_json::from_str::<Frame<Vec<RawTrade>>>(text) {
                Ok(f) => {
                    for t in f.data {
                        if let Some(id) = self.wanted.get(&t.s, Stream::Trades) {
                            let aggressor = if t.side == "Sell" { Side::Sell } else { Side::Buy };
                            let p = MdPayload::Trade(TradePrint { price: t.p, qty: t.v, aggressor, trade_id: t.i });
                            out.push(event(id, Some(t.t), local, clock, p));
                        }
                    }
                }
                Err(e) => bad(e),
            }
        } else if topic.starts_with("allLiquidation.") {
            match serde_json::from_str::<Frame<Vec<RawLiq>>>(text) {
                Ok(f) => {
                    for l in f.data {
                        if let Some(id) = self.wanted.get(&l.s, Stream::Liquidations) {
                            // `S = Buy`: a long position was liquidated, so the
                            // liquidation order sells.
                            let side = if l.side == "Buy" { Side::Sell } else { Side::Buy };
                            let p = MdPayload::Liquidation(Liquidation { side, price: l.p, qty: l.v });
                            out.push(event(id, Some(l.t), local, clock, p));
                        }
                    }
                }
                Err(e) => bad(e),
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.books.clear();
        self.tickers.clear();
    }
}

// ---------- wire types ----------

#[derive(Deserialize)]
struct Head {
    topic: Option<String>,
    success: Option<bool>,
    ret_msg: Option<String>,
}

#[derive(Deserialize)]
struct Frame<T> {
    topic: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    ts: i64,
    #[serde(default)]
    cts: Option<i64>,
    data: T,
}

#[derive(Deserialize)]
struct RawBook {
    s: String,
    b: Vec<Vec<String>>,
    a: Vec<Vec<String>>,
    u: u64,
    #[serde(default)]
    seq: Option<u64>,
}

#[derive(Deserialize)]
struct RawTrade {
    #[serde(rename = "T")]
    t: i64,
    s: String,
    #[serde(rename = "S")]
    side: String,
    #[serde(deserialize_with = "de_dec")]
    v: Decimal,
    #[serde(deserialize_with = "de_dec")]
    p: Decimal,
    i: String,
}

#[derive(Deserialize)]
struct RawLiq {
    #[serde(rename = "T")]
    t: i64,
    s: String,
    #[serde(rename = "S")]
    side: String,
    #[serde(deserialize_with = "de_dec")]
    v: Decimal,
    #[serde(deserialize_with = "de_dec")]
    p: Decimal,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTicker {
    symbol: String,
    #[serde(default, deserialize_with = "de_dec_opt")]
    mark_price: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    index_price: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    open_interest: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    open_interest_value: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    funding_rate: Option<Decimal>,
    #[serde(default, deserialize_with = "de_i64_opt")]
    next_funding_time: Option<i64>,
}

#[derive(Deserialize)]
struct ServerTime {
    time: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope<T> {
    ret_code: i64,
    #[serde(default)]
    ret_msg: String,
    result: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstrumentsPage {
    list: Vec<RawInstrument>,
    #[serde(default)]
    next_page_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInstrument {
    symbol: String,
    contract_type: String,
    status: String,
    base_coin: String,
    quote_coin: String,
    settle_coin: String,
    #[serde(default, deserialize_with = "de_i64_opt")]
    launch_time: Option<i64>,
    price_filter: PriceFilter,
    lot_size_filter: LotFilter,
    /// Minutes.
    #[serde(default)]
    funding_interval: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PriceFilter {
    #[serde(deserialize_with = "de_dec")]
    tick_size: Decimal,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LotFilter {
    #[serde(deserialize_with = "de_dec")]
    qty_step: Decimal,
    #[serde(default, deserialize_with = "de_dec_opt")]
    min_notional_value: Option<Decimal>,
}

fn parse_instruments(venue: &VenueId, list: Vec<RawInstrument>) -> Vec<Instrument> {
    list.into_iter()
        .filter(|r| r.contract_type == "LinearPerpetual")
        .filter_map(|r| {
            let status = match r.status.as_str() {
                "Trading" => InstrumentStatus::Trading,
                "PreLaunch" => InstrumentStatus::PreLaunch,
                "Closed" => InstrumentStatus::Delisted,
                _ => InstrumentStatus::Halted,
            };
            Some(Instrument {
                id: InstrumentId::new(venue.clone(), r.symbol, Kind::Perp).ok()?,
                base: r.base_coin,
                quote: r.quote_coin,
                settle: r.settle_coin,
                tick_size: r.price_filter.tick_size,
                lot_size: r.lot_size_filter.qty_step,
                min_notional: r.lot_size_filter.min_notional_value,
                contract_size: Decimal::ONE,
                funding_interval_h: r.funding_interval.filter(|m| *m >= 60).map(|m| m / 60),
                status,
                listed_at: r.launch_time.filter(|t| *t > 0).and_then(DateTime::from_timestamp_millis),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Level;

    // Recorded 2026-12-07 from stream.bybit.com/v5/public/linear (books trimmed).
    const BOOK_SNAP: &str = r#"{"topic":"orderbook.50.BTCUSDT","type":"snapshot","ts":1796597445894,"data":{"s":"BTCUSDT","b":[["45697.40","0.146"],["45697.30","0.001"],["45696.80","0.003"]],"a":[["45697.50","0.411"],["45698.10","0.004"],["45698.20","0.001"]],"u":63649607,"seq":864560875700},"cts":1796597445892}"#;
    const BOOK_DELTA: &str = r#"{"topic":"orderbook.50.BTCUSDT","type":"delta","ts":1796597445914,"data":{"s":"BTCUSDT","b":[["45688.10","0.267"]],"a":[["45697.50","0.409"],["45698.10","0.008"],["45698.20","0"],["45704.20","0.001"]],"u":63649608,"seq":864560875743},"cts":1796597445912}"#;
    const BBO: &str = r#"{"topic":"orderbook.1.BTCUSDT","ts":1796597446216,"type":"snapshot","data":{"s":"BTCUSDT","b":[["45697.4","0.796"]],"a":[["45697.5","0.411"]],"u":54966604,"seq":864560876858},"cts":1796597446214}"#;
    const TRADE: &str = r#"{"topic":"publicTrade.BTCUSDT","type":"snapshot","ts":1796597446542,"data":[{"T":1796597446540,"s":"BTCUSDT","S":"Sell","v":"0.001","p":"45697.40","L":"ZeroMinusTick","i":"171e3ee0-5274-51a9-9580-6d8a132e7de9","BT":false,"RPI":false,"seq":864560877994},{"T":1796597446540,"s":"BTCUSDT","S":"Buy","v":"0.010","p":"45697.50","L":"ZeroPlusTick","i":"7d61da1d-b407-53a2-9f27-6bbf3527dd72","BT":false,"RPI":false,"seq":864560877994}]}"#;
    const TICKER_SNAP: &str = r#"{"topic":"tickers.BTCUSDT","type":"snapshot","data":{"symbol":"BTCUSDT","tickDirection":"PlusTick","lastPrice":"45697.40","markPrice":"45689.70","indexPrice":"45708.72","openInterest":"69104.505","openInterestValue":"3157364102.10","fundingIntervalHour":"8","nextFundingTime":"1796601600000","fundingRate":"0.00001002","bid1Price":"45697.40","bid1Size":"0.163","ask1Price":"45697.50","ask1Size":"0.654","preOpenPrice":"","preQty":""},"cs":864560873195,"ts":1796597445459}"#;
    const TICKER_DELTA_BBO: &str = r#"{"topic":"tickers.BTCUSDT","type":"delta","data":{"symbol":"BTCUSDT","tickDirection":"ZeroPlusTick","bid1Price":"45697.40","bid1Size":"0.121","ask1Price":"45697.50","ask1Size":"0.722"},"cs":864560873602,"ts":1796597445559}"#;
    const TICKER_DELTA_MARK: &str = r#"{"topic":"tickers.BTCUSDT","type":"delta","data":{"symbol":"BTCUSDT","markPrice":"45690.10"},"cs":864560873700,"ts":1796597445659}"#;
    const LIQ: &str = r#"{"topic":"allLiquidation.BTCUSDT","type":"snapshot","ts":1796597449000,"data":[{"T":1796597448999,"s":"BTCUSDT","S":"Buy","v":"0.250","p":"45500.10"}]}"#;
    const PONG: &str = r#"{"success":true,"ret_msg":"pong","conn_id":"x","op":"ping"}"#;

    fn parser(streams: &[Stream]) -> BybitParser {
        let id: InstrumentId = "bybit_linear:BTCUSDT:perp".parse().unwrap();
        BybitParser::new(&[id], streams.iter().copied(), 20)
    }

    fn feed(p: &mut BybitParser, frames: &[&str]) -> Result<Vec<MdEvent>, String> {
        let clock = ClockOffset::new();
        let mut out = Vec::new();
        for f in frames {
            p.parse(f, Utc::now(), &clock, &mut out)?;
        }
        Ok(out)
    }

    #[test]
    fn should_apply_book_delta_on_top_of_snapshot() {
        let evs = feed(&mut parser(&[Stream::Book]), &[BOOK_SNAP, BOOK_DELTA]).unwrap();
        assert_eq!(evs.len(), 2);
        let MdPayload::Book(b) = &evs[1].payload else { panic!() };
        assert_eq!(b.bids[0], Level::new(dec!(45697.40), dec!(0.146)));
        assert_eq!(b.bids.last().unwrap(), &Level::new(dec!(45688.10), dec!(0.267)));
        assert_eq!(b.asks, vec![Level::new(dec!(45697.50), dec!(0.409)), Level::new(dec!(45698.10), dec!(0.008)), Level::new(dec!(45704.20), dec!(0.001))]);
        assert_eq!(b.sequence, Some(864_560_875_743));
        assert_eq!(evs[1].ts_exchange.timestamp_millis(), 1_796_597_445_912);
    }

    #[test]
    fn should_fail_on_update_id_gap_and_wait_for_snapshot_after_reset() {
        let mut p = parser(&[Stream::Book]);
        let gap = BOOK_DELTA.replace("63649608", "63649610");
        assert!(feed(&mut p, &[BOOK_SNAP, &gap]).unwrap_err().contains("sequence gap"));
        p.reset();
        assert!(feed(&mut p, &[BOOK_DELTA]).unwrap().is_empty());
    }

    #[test]
    fn should_parse_orderbook_1_as_bbo() {
        let evs = feed(&mut parser(&[Stream::Bbo]), &[BBO, BOOK_SNAP]).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].payload, MdPayload::Bbo(Bbo { bid: dec!(45697.4), bid_size: dec!(0.796), ask: dec!(45697.5), ask_size: dec!(0.411) }));
    }

    #[test]
    fn should_take_trade_side_as_taker_side() {
        let evs = feed(&mut parser(&[Stream::Trades]), &[TRADE]).unwrap();
        let sides: Vec<Side> = evs
            .iter()
            .map(|e| match &e.payload {
                MdPayload::Trade(t) => t.aggressor,
                _ => panic!(),
            })
            .collect();
        assert_eq!(sides, vec![Side::Sell, Side::Buy]);
        let MdPayload::Trade(t) = &evs[1].payload else { panic!() };
        assert_eq!((t.price, t.qty, t.trade_id.as_str()), (dec!(45697.50), dec!(0.010), "7d61da1d-b407-53a2-9f27-6bbf3527dd72"));
    }

    #[test]
    fn should_split_tickers_and_merge_partial_deltas() {
        let mut p = parser(&[Stream::Funding, Stream::Mark, Stream::OpenInterest]);
        let evs = feed(&mut p, &[TICKER_SNAP]).unwrap();
        assert_eq!(evs.len(), 3);
        let MdPayload::Funding(f) = evs[0].payload else { panic!() };
        assert_eq!((f.rate, f.predicted), (dec!(0.00001002), true));
        assert_eq!(f.funding_time.unwrap().timestamp_millis(), 1_796_601_600_000);
        assert_eq!(evs[1].payload, MdPayload::Mark(Mark { mark: dec!(45689.70), index: Some(dec!(45708.72)) }));
        assert_eq!(evs[2].payload, MdPayload::OpenInterest(OpenInterest { qty: dec!(69104.505), notional: Some(dec!(3157364102.10)) }));
        // A BBO-only delta emits nothing; a mark-only delta keeps the cached index.
        assert!(feed(&mut p, &[TICKER_DELTA_BBO]).unwrap().is_empty());
        let evs = feed(&mut p, &[TICKER_DELTA_MARK]).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].payload, MdPayload::Mark(Mark { mark: dec!(45690.10), index: Some(dec!(45708.72)) }));
    }

    #[test]
    fn should_map_liquidated_long_to_sell_order() {
        let evs = feed(&mut parser(&[Stream::Liquidations]), &[LIQ, PONG]).unwrap();
        assert_eq!(evs[0].payload, MdPayload::Liquidation(Liquidation { side: Side::Sell, price: dec!(45500.10), qty: dec!(0.250) }));
    }

    #[test]
    fn should_batch_subscribe_args_by_ten() {
        let ids: Vec<InstrumentId> =
            ["BTCUSDT", "ETHUSDT", "SOLUSDT"].iter().map(|s| format!("bybit_linear:{s}:perp").parse().unwrap()).collect();
        let specs = ws_specs(&ids, &Stream::ALL.into_iter().collect(), &ConnectorConfig::default());
        assert_eq!(specs.len(), 1);
        // 5 topics x 3 symbols = 15 args -> 2 requests; 7 streams x 3 covered.
        assert_eq!(specs[0].subscribe.len(), 2);
        assert!(specs[0].subscribe[0].contains("orderbook.50.BTCUSDT"));
        assert_eq!(specs[0].covers.len(), 21);
    }

    #[test]
    fn should_parse_linear_perpetuals_only() {
        let raw = r#"[{"symbol":"BTCUSDT","contractType":"LinearPerpetual","status":"Trading","baseCoin":"BTC","quoteCoin":"USDT","launchTime":"1584230400000","priceFilter":{"minPrice":"0.10","tickSize":"0.10"},"lotSizeFilter":{"minOrderQty":"0.001","qtyStep":"0.001","minNotionalValue":"5"},"fundingInterval":480,"settleCoin":"USDT"},
                      {"symbol":"BTCUSDT-26DEC26","contractType":"LinearFutures","status":"Trading","baseCoin":"BTC","quoteCoin":"USDT","launchTime":"0","priceFilter":{"tickSize":"0.5"},"lotSizeFilter":{"qtyStep":"0.001"},"fundingInterval":0,"settleCoin":"USDT"}]"#;
        let v = parse_instruments(&VenueId::new("bybit_linear").unwrap(), serde_json::from_str(raw).unwrap());
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].tick_size, v[0].lot_size, v[0].min_notional), (dec!(0.10), dec!(0.001), Some(dec!(5))));
        assert_eq!((v[0].funding_interval_h, v[0].status), (Some(8), InstrumentStatus::Trading));
    }

    #[tokio::test]
    #[ignore = "live network"]
    async fn live_smoke() {
        let md = BybitLinear::new(ConnectorConfig::default()).unwrap();
        super::super::smoke::run(&md, &["BTCUSDT", "ETHUSDT", "SOLUSDT", "XRPUSDT", "DOGEUSDT"], 45, true).await;
    }
}
