//! Binance USD-M futures (perps), public data.
//!
//! Binance split the USD-M WS by traffic class: `/public` serves
//! `@depth20@100ms` and `@bookTicker`, `/market` serves `@aggTrade`,
//! `@markPrice@1s` (mark + index + predicted funding) and `@forceOrder`; the
//! legacy root URL silently drops the `/market` streams (seen 2026-12-07).
//! Open interest has no WS stream and is polled from REST. Every REST call
//! stops on 429 / 418 / 403 until the pause of the process is over.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use shared_core::market::{
    Bbo, BookSnapshot, Funding, Instrument, InstrumentId, InstrumentStatus, Kind, Liquidation, Mark, MarketData, MdEvent,
    MdPayload, OpenInterest, Stream, Subscription, TradePrint, VenueId,
};
use shared_core::types::{BotError, Side};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use super::{
    chunk, de_dec, de_dec_opt, de_i64_opt, event, http_client, levels, measure_clock, perp_symbols, requested, run_ws,
    spawn_clock_task, stale_for, venue_err, ClockOffset, ConnectorConfig, TimeSource, Wanted, WsParser, WsSpec,
};

use crate::platform::terminal::rest_budget::{usdm_pause, VenuePause};

const REST: &str = "https://fapi.binance.com";
const WS_PUBLIC: &str = "wss://fstream.binance.com/public/stream?streams=";
const WS_MARKET: &str = "wss://fstream.binance.com/market/stream?streams=";
const DEFAULT_FUNDING_H: u32 = 8;

const SUPPORTED: [Stream; 7] = Stream::ALL;

/// Binance USD-M perp connector (`binance_usdm`).
pub struct BinanceUsdm {
    inner: Arc<Inner>,
}

struct Inner {
    venue: VenueId,
    http: reqwest::Client,
    clock: Arc<ClockOffset>,
    cfg: ConnectorConfig,
    rest: String,
    pause: Arc<VenuePause>,
}

impl Inner {
    fn at(rest: &str, pause: Arc<VenuePause>, cfg: ConnectorConfig) -> Result<Self, BotError> {
        let clock = Arc::new(ClockOffset::new());
        Ok(Self { venue: VenueId::new("binance_usdm")?, http: http_client(&cfg)?, clock, cfg, rest: rest.to_string(), pause })
    }

    /// GET + JSON decode of `/fapi/v1/<path>`; nothing is sent while the venue has us on hold.
    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, BotError> {
        let err = |e: &dyn std::fmt::Display| venue_err(&self.venue, format!("GET {path}: {e}"));
        self.pause.check().map_err(|e| err(&e))?;
        let resp = self.http.get(format!("{}/fapi/v1/{path}", self.rest)).send().await.map_err(|e| err(&e))?;
        let status = resp.status();
        self.pause.observe(status.as_u16(), resp.headers());
        if !status.is_success() {
            return Err(err(&format!("HTTP {status}")));
        }
        resp.json().await.map_err(|e| err(&e))
    }
}

impl BinanceUsdm {
    /// # Errors
    /// HTTP client construction failure.
    pub fn new(cfg: ConnectorConfig) -> Result<Self, BotError> {
        Ok(Self { inner: Arc::new(Inner::at(REST, usdm_pause(), cfg)?) })
    }
}

#[async_trait]
impl TimeSource for Inner {
    async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError> {
        let t: ServerTime = self.get("time").await?;
        DateTime::from_timestamp_millis(t.server_time).ok_or_else(|| venue_err(&self.venue, "bad serverTime"))
    }
    fn clock(&self) -> &ClockOffset {
        &self.clock
    }
    fn venue_id(&self) -> &VenueId {
        &self.venue
    }
}

#[async_trait]
impl MarketData for BinanceUsdm {
    fn venue(&self) -> &VenueId {
        &self.inner.venue
    }

    fn supported_streams(&self) -> &[Stream] {
        &SUPPORTED
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
        let i = &self.inner;
        let info: ExchangeInfo = i.get("exchangeInfo").await?;
        // Only symbols with a non-default interval are listed; best effort.
        let intervals: Vec<FundingInfo> = match i.get("fundingInfo").await {
            Ok(v) => v,
            Err(e) => {
                warn!(venue = %i.venue, error = %e, "fundingInfo unavailable, assuming 8h");
                Vec::new()
            }
        };
        let intervals: HashMap<String, u32> = intervals.into_iter().map(|f| (f.symbol, f.funding_interval_hours)).collect();
        Ok(parse_instruments(&i.venue, info, &intervals))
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
            let parser = BinanceParser::new(&ids, streams.iter().copied());
            tokio::spawn(run_ws(spec, parser, Arc::clone(&i.clock), tx.clone(), i.cfg.clone()));
        }
        if streams.contains(&Stream::OpenInterest) {
            for id in ids {
                tokio::spawn(poll_open_interest(Arc::clone(&self.inner), id, tx.clone()));
            }
        }
        Ok(rx)
    }
}

/// Splits the subscription into `/public` and `/market` sockets.
fn ws_specs(ids: &[InstrumentId], streams: &HashSet<Stream>, cfg: &ConnectorConfig) -> Vec<WsSpec> {
    let mut public: Vec<(String, InstrumentId, Vec<Stream>)> = Vec::new();
    let mut market: Vec<(String, InstrumentId, Vec<Stream>)> = Vec::new();
    for id in ids {
        let s = id.symbol.to_lowercase();
        if streams.contains(&Stream::Book) {
            public.push((format!("{s}@depth20@100ms"), id.clone(), vec![Stream::Book]));
        }
        if streams.contains(&Stream::Bbo) {
            public.push((format!("{s}@bookTicker"), id.clone(), vec![Stream::Bbo]));
        }
        if streams.contains(&Stream::Trades) {
            market.push((format!("{s}@aggTrade"), id.clone(), vec![Stream::Trades]));
        }
        let mark: Vec<Stream> = [Stream::Mark, Stream::Funding].into_iter().filter(|x| streams.contains(x)).collect();
        if !mark.is_empty() {
            market.push((format!("{s}@markPrice@1s"), id.clone(), mark));
        }
        if streams.contains(&Stream::Liquidations) {
            market.push((format!("{s}@forceOrder"), id.clone(), vec![Stream::Liquidations]));
        }
    }
    let mut out = Vec::new();
    for (base, class, topics) in [(WS_PUBLIC, "public", public), (WS_MARKET, "market", market)] {
        for (n, group) in chunk(&topics, cfg.topics_per_socket).into_iter().enumerate() {
            let names: Vec<&str> = group.iter().map(|(t, _, _)| t.as_str()).collect();
            let covers: Vec<(InstrumentId, Stream)> =
                group.iter().flat_map(|(_, id, ss)| ss.iter().map(|s| (id.clone(), *s))).collect();
            let kinds: HashSet<Stream> = covers.iter().map(|(_, s)| *s).collect();
            out.push(WsSpec {
                label: format!("binance_usdm/{class}#{n}"),
                url: format!("{base}{}", names.join("/")),
                subscribe: Vec::new(),
                ping: None,
                stale_after: stale_for(&kinds, cfg),
                covers,
            });
        }
    }
    out
}

/// Polls `/fapi/v1/openInterest` for one symbol until the channel closes; a
/// poll that falls into a pause is left out.
async fn poll_open_interest(inner: Arc<Inner>, id: InstrumentId, tx: mpsc::Sender<MdEvent>) {
    let path = format!("openInterest?symbol={}", id.symbol);
    let mut tick = tokio::time::interval(inner.cfg.poll_every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = tx.closed() => return,
            _ = tick.tick() => {}
        }
        if inner.pause.check().is_err() {
            continue;
        }
        match inner.get::<RawOpenInterest>(&path).await {
            Ok(raw) => {
                let ev = event(&id, Some(raw.time), Utc::now(), &inner.clock, MdPayload::OpenInterest(OpenInterest { qty: raw.open_interest, notional: None }));
                if tx.send(ev).await.is_err() {
                    return;
                }
            }
            Err(e) => warn!(instrument = %id, error = %e, "open interest poll failed"),
        }
    }
}

// ---------- parser ----------

struct BinanceParser {
    wanted: Wanted,
}

impl BinanceParser {
    fn new(ids: &[InstrumentId], streams: impl IntoIterator<Item = Stream>) -> Self {
        Self { wanted: Wanted::new(ids, streams) }
    }
}

impl WsParser for BinanceParser {
    fn parse(&mut self, text: &str, local: DateTime<Utc>, clock: &ClockOffset, out: &mut Vec<MdEvent>) -> Result<(), String> {
        let env: Envelope = match serde_json::from_str(text) {
            Ok(e) => e,
            Err(e) => {
                debug!(error = %e, "binance_usdm: unparsed frame");
                return Ok(());
            }
        };
        let ev = |id: &InstrumentId, ts: i64, p: MdPayload| event(id, Some(ts), local, clock, p);
        let w = &self.wanted;
        match env.data {
            Data::Depth(d) => {
                if let Some(id) = w.get(&d.s, Stream::Book) {
                    let book = BookSnapshot { bids: levels(&d.b)?, asks: levels(&d.a)?, sequence: Some(d.u) };
                    out.push(ev(id, d.t, MdPayload::Book(book)));
                }
            }
            Data::BookTicker(b) => {
                if let Some(id) = w.get(&b.s, Stream::Bbo) {
                    out.push(ev(id, b.t, MdPayload::Bbo(Bbo { bid: b.b, bid_size: b.bq, ask: b.a, ask_size: b.aq })));
                }
            }
            Data::AggTrade(t) => {
                if let Some(id) = w.get(&t.s, Stream::Trades) {
                    // `m = true`: the buyer was the maker, so the aggressor sold.
                    let aggressor = if t.m { Side::Sell } else { Side::Buy };
                    let print = TradePrint { price: t.p, qty: t.q, aggressor, trade_id: t.a.to_string() };
                    out.push(ev(id, t.t, MdPayload::Trade(print)));
                }
            }
            Data::MarkPrice(m) => {
                if let Some(id) = w.get(&m.s, Stream::Mark) {
                    out.push(ev(id, m.e, MdPayload::Mark(Mark { mark: m.p, index: m.i })));
                }
                if let (Some(id), Some(rate)) = (w.get(&m.s, Stream::Funding), m.r) {
                    let funding_time = m.t.filter(|t| *t > 0).and_then(DateTime::from_timestamp_millis);
                    out.push(ev(id, m.e, MdPayload::Funding(Funding { rate, funding_time, predicted: true })));
                }
            }
            Data::ForceOrder(f) => {
                let o = f.o;
                if let Some(id) = w.get(&o.s, Stream::Liquidations) {
                    let side = if o.side.eq_ignore_ascii_case("SELL") { Side::Sell } else { Side::Buy };
                    let price = o.ap.filter(|p| !p.is_zero()).unwrap_or(o.p);
                    let qty = o.z.filter(|q| !q.is_zero()).unwrap_or(o.q);
                    out.push(ev(id, o.t, MdPayload::Liquidation(Liquidation { side, price, qty })));
                }
            }
        }
        Ok(())
    }
}

// ---------- wire types ----------

#[derive(Deserialize)]
struct Envelope {
    data: Data,
}

#[derive(Deserialize)]
#[serde(tag = "e")]
enum Data {
    #[serde(rename = "depthUpdate")]
    Depth(RawDepth),
    #[serde(rename = "bookTicker")]
    BookTicker(RawBookTicker),
    #[serde(rename = "aggTrade")]
    AggTrade(RawAggTrade),
    #[serde(rename = "markPriceUpdate")]
    MarkPrice(RawMarkPrice),
    #[serde(rename = "forceOrder")]
    ForceOrder(RawForceOrder),
}

#[derive(Deserialize)]
struct RawDepth {
    s: String,
    #[serde(rename = "T")]
    t: i64,
    u: u64,
    b: Vec<Vec<String>>,
    a: Vec<Vec<String>>,
}

#[derive(Deserialize)]
struct RawBookTicker {
    s: String,
    #[serde(rename = "T")]
    t: i64,
    #[serde(deserialize_with = "de_dec")]
    b: rust_decimal::Decimal,
    #[serde(rename = "B", deserialize_with = "de_dec")]
    bq: rust_decimal::Decimal,
    #[serde(deserialize_with = "de_dec")]
    a: rust_decimal::Decimal,
    #[serde(rename = "A", deserialize_with = "de_dec")]
    aq: rust_decimal::Decimal,
}

#[derive(Deserialize)]
struct RawAggTrade {
    s: String,
    a: u64,
    #[serde(deserialize_with = "de_dec")]
    p: rust_decimal::Decimal,
    #[serde(deserialize_with = "de_dec")]
    q: rust_decimal::Decimal,
    #[serde(rename = "T")]
    t: i64,
    m: bool,
}

#[derive(Deserialize)]
struct RawMarkPrice {
    s: String,
    #[serde(rename = "E")]
    e: i64,
    #[serde(deserialize_with = "de_dec")]
    p: rust_decimal::Decimal,
    #[serde(default, deserialize_with = "de_dec_opt")]
    i: Option<rust_decimal::Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    r: Option<rust_decimal::Decimal>,
    #[serde(rename = "T", default, deserialize_with = "de_i64_opt")]
    t: Option<i64>,
}

#[derive(Deserialize)]
struct RawForceOrder {
    o: RawForceOrderBody,
}

#[derive(Deserialize)]
struct RawForceOrderBody {
    s: String,
    #[serde(rename = "S")]
    side: String,
    #[serde(deserialize_with = "de_dec")]
    q: rust_decimal::Decimal,
    #[serde(deserialize_with = "de_dec")]
    p: rust_decimal::Decimal,
    #[serde(default, deserialize_with = "de_dec_opt")]
    ap: Option<rust_decimal::Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    z: Option<rust_decimal::Decimal>,
    #[serde(rename = "T")]
    t: i64,
}

#[derive(Deserialize)]
struct RawOpenInterest {
    #[serde(rename = "openInterest", deserialize_with = "de_dec")]
    open_interest: rust_decimal::Decimal,
    time: i64,
}

#[derive(Deserialize)]
struct ServerTime {
    #[serde(rename = "serverTime")]
    server_time: i64,
}

#[derive(Deserialize)]
struct FundingInfo {
    symbol: String,
    #[serde(rename = "fundingIntervalHours")]
    funding_interval_hours: u32,
}

#[derive(Deserialize)]
struct ExchangeInfo {
    symbols: Vec<RawSymbol>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSymbol {
    symbol: String,
    contract_type: String,
    status: String,
    base_asset: String,
    quote_asset: String,
    margin_asset: String,
    #[serde(default)]
    onboard_date: Option<i64>,
    #[serde(default)]
    filters: Vec<serde_json::Value>,
}

fn filter_dec(filters: &[serde_json::Value], kind: &str, field: &str) -> Option<rust_decimal::Decimal> {
    filters
        .iter()
        .find(|f| f["filterType"] == kind)
        .and_then(|f| f[field].as_str())
        .and_then(super::parse_dec)
}

/// Perpetuals (crypto and tokenized `TRADIFI_PERPETUAL`) from `/fapi/v1/exchangeInfo`.
fn parse_instruments(venue: &VenueId, info: ExchangeInfo, intervals: &HashMap<String, u32>) -> Vec<Instrument> {
    info.symbols
        .into_iter()
        .filter(|s| matches!(s.contract_type.as_str(), "PERPETUAL" | "TRADIFI_PERPETUAL"))
        .filter_map(|s| {
            let id = InstrumentId::new(venue.clone(), s.symbol.clone(), Kind::Perp).ok()?;
            let status = match s.status.as_str() {
                "TRADING" => InstrumentStatus::Trading,
                "PENDING_TRADING" => InstrumentStatus::PreLaunch,
                "CLOSE" | "DELIVERING" | "DELIVERED" => InstrumentStatus::Delisted,
                _ => InstrumentStatus::Halted,
            };
            Some(Instrument {
                id,
                tick_size: filter_dec(&s.filters, "PRICE_FILTER", "tickSize")?,
                lot_size: filter_dec(&s.filters, "LOT_SIZE", "stepSize")?,
                min_notional: filter_dec(&s.filters, "MIN_NOTIONAL", "notional"),
                contract_size: rust_decimal::Decimal::ONE,
                funding_interval_h: Some(intervals.get(&s.symbol).copied().unwrap_or(DEFAULT_FUNDING_H)),
                status,
                listed_at: s.onboard_date.and_then(DateTime::from_timestamp_millis),
                base: s.base_asset,
                quote: s.quote_asset,
                settle: s.margin_asset,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Level;
    use std::time::Duration;

    use crate::platform::terminal::mock_venue::MockVenue;

    // Recorded 2026-12-07 from fstream.binance.com (/public and /market).
    const DEPTH: &str = r#"{"stream":"btcusdt@depth20@100ms","data":{"e":"depthUpdate","E":1796597495869,"T":1796597495868,"s":"BTCUSDT","ps":"BTCUSDT","U":12363075112587,"u":12363075124847,"pu":12363075112570,"b":[["45672.50","0.393"],["45672.40","0.002"]],"a":[["45672.60","1.516"],["45672.70","0.006"]]}}"#;
    const BOOK_TICKER: &str = r#"{"stream":"btcusdt@bookTicker","data":{"e":"bookTicker","u":12363075120902,"s":"BTCUSDT","ps":"BTCUSDT","b":"45672.50","B":"0.293","a":"45672.60","A":"1.274","T":1796597495834,"E":1796597495834,"st":1}}"#;
    const AGG_TRADE: &str = r#"{"stream":"btcusdt@aggTrade","data":{"e":"aggTrade","E":1796597495845,"a":3604293548,"s":"BTCUSDT","p":"45672.70","q":"0.004","nq":"0.004","f":8463623810,"l":8463623811,"T":1796597495826,"m":true,"st":1}}"#;
    const MARK: &str = r#"{"stream":"btcusdt@markPrice@1s","data":{"e":"markPriceUpdate","E":1796597496000,"s":"BTCUSDT","p":"45679.80000000","ap":"45679.80000000","P":"45966.00829408","i":"45682.98434783","r":"0.00001325","T":1796601600000,"st":1}}"#;
    const FORCE: &str = r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1796597496115,"o":{"s":"BTCUSDT","S":"SELL","o":"LIMIT","f":"IOC","q":"5621","p":"0.0512000","ap":"0.0521300","X":"FILLED","l":"2943","z":"5621","T":1796597495218,"ps":"BTCUSDT","st":1}}}"#;

    fn parse_all(frames: &[&str], streams: &[Stream]) -> Vec<MdEvent> {
        let id: InstrumentId = "binance_usdm:BTCUSDT:perp".parse().unwrap();
        let mut p = BinanceParser::new(&[id], streams.iter().copied());
        let clock = ClockOffset::new();
        let mut out = Vec::new();
        for f in frames {
            p.parse(f, Utc::now(), &clock, &mut out).unwrap();
        }
        out
    }

    #[test]
    fn should_parse_depth20_as_book_with_sequence_and_exchange_time() {
        let ev = &parse_all(&[DEPTH], &[Stream::Book])[0];
        let MdPayload::Book(b) = &ev.payload else { panic!("{ev:?}") };
        assert_eq!(b.bids[0], Level::new(dec!(45672.50), dec!(0.393)));
        assert_eq!(b.asks[1], Level::new(dec!(45672.70), dec!(0.006)));
        assert_eq!(b.sequence, Some(12_363_075_124_847));
        assert_eq!(ev.ts_exchange.timestamp_millis(), 1_796_597_495_868);
    }

    #[test]
    fn should_parse_book_ticker_as_bbo() {
        let ev = &parse_all(&[BOOK_TICKER], &[Stream::Bbo])[0];
        assert_eq!(ev.payload, MdPayload::Bbo(Bbo { bid: dec!(45672.50), bid_size: dec!(0.293), ask: dec!(45672.60), ask_size: dec!(1.274) }));
    }

    #[test]
    fn should_map_buyer_maker_agg_trade_to_sell_aggressor() {
        let ev = &parse_all(&[AGG_TRADE], &[Stream::Trades])[0];
        assert_eq!(
            ev.payload,
            MdPayload::Trade(TradePrint { price: dec!(45672.70), qty: dec!(0.004), aggressor: Side::Sell, trade_id: "3604293548".into() })
        );
    }

    #[test]
    fn should_split_mark_price_into_mark_and_predicted_funding() {
        let evs = parse_all(&[MARK], &[Stream::Mark, Stream::Funding]);
        assert_eq!(evs[0].payload, MdPayload::Mark(Mark { mark: dec!(45679.8), index: Some(dec!(45682.98434783)) }));
        let MdPayload::Funding(f) = evs[1].payload else { panic!() };
        assert_eq!(f.rate, dec!(0.00001325));
        assert!(f.predicted);
        assert_eq!(f.funding_time.unwrap().timestamp_millis(), 1_796_601_600_000);
        // Only the wanted half is emitted.
        assert_eq!(parse_all(&[MARK], &[Stream::Funding]).len(), 1);
    }

    #[test]
    fn should_parse_force_order_with_average_price_and_filled_qty() {
        let ev = &parse_all(&[FORCE], &[Stream::Liquidations])[0];
        assert_eq!(ev.payload, MdPayload::Liquidation(Liquidation { side: Side::Sell, price: dec!(0.05213), qty: dec!(5621) }));
    }

    #[test]
    fn should_ignore_unwanted_symbols_streams_and_garbage() {
        assert!(parse_all(&[DEPTH], &[Stream::Bbo]).is_empty());
        assert!(parse_all(&[&DEPTH.replace("BTCUSDT", "ETHUSDT")], &[Stream::Book]).is_empty());
        assert!(parse_all(&[r#"{"result":null,"id":1}"#, "not json"], &Stream::ALL).is_empty());
    }

    #[test]
    fn should_route_streams_to_public_and_market_sockets() {
        let id: InstrumentId = "binance_usdm:BTCUSDT:perp".parse().unwrap();
        let specs = ws_specs(&[id], &Stream::ALL.into_iter().collect(), &ConnectorConfig::default());
        assert_eq!(specs.len(), 2);
        assert!(specs[0].url.starts_with(WS_PUBLIC) && specs[0].url.ends_with("btcusdt@depth20@100ms/btcusdt@bookTicker"));
        assert!(specs[1].url.contains("/market/") && specs[1].url.contains("btcusdt@markPrice@1s"));
        // OI is REST-polled, so no socket covers it.
        assert!(specs.iter().all(|s| s.covers.iter().all(|(_, st)| *st != Stream::OpenInterest)));
        assert_eq!(specs[1].covers.len(), 4);
    }

    #[test]
    fn should_parse_perpetuals_from_exchange_info() {
        let raw = r#"{"symbols":[
          {"symbol":"BTCUSDT","pair":"BTCUSDT","contractType":"PERPETUAL","onboardDate":1567965300000,"status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","marginAsset":"USDT",
           "filters":[{"minPrice":"556.80","filterType":"PRICE_FILTER","tickSize":"0.10","maxPrice":"4529764"},{"stepSize":"0.001","filterType":"LOT_SIZE","minQty":"0.001","maxQty":"1000"},{"filterType":"MIN_NOTIONAL","notional":"50"}]},
          {"symbol":"GTCUSDT","contractType":"PERPETUAL","status":"SETTLING","baseAsset":"GTC","quoteAsset":"USDT","marginAsset":"USDT",
           "filters":[{"filterType":"PRICE_FILTER","tickSize":"0.001"},{"filterType":"LOT_SIZE","stepSize":"0.1"}]},
          {"symbol":"BTCUSDT_261225","contractType":"CURRENT_QUARTER","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","marginAsset":"USDT","filters":[]}]}"#;
        let venue = VenueId::new("binance_usdm").unwrap();
        let intervals = HashMap::from([("GTCUSDT".to_string(), 4)]);
        let v = parse_instruments(&venue, serde_json::from_str(raw).unwrap(), &intervals);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].id.to_string(), "binance_usdm:BTCUSDT:perp");
        assert_eq!((v[0].tick_size, v[0].lot_size, v[0].min_notional), (dec!(0.10), dec!(0.001), Some(dec!(50))));
        assert_eq!(v[0].funding_interval_h, Some(8));
        assert_eq!(v[0].listed_at.unwrap().timestamp_millis(), 1_567_965_300_000);
        assert_eq!((v[1].status, v[1].funding_interval_h), (InstrumentStatus::Halted, Some(4)));
    }

    #[tokio::test]
    async fn should_stop_every_poll_until_retry_after_and_then_go_on() {
        let v = MockVenue::start(1, 1).await;
        let pause = Arc::new(VenuePause::default());
        let cfg = ConnectorConfig { poll_every: Duration::from_millis(20), ..ConnectorConfig::default() };
        let inner = Arc::new(Inner::at(&v.base, pause.clone(), cfg).unwrap());
        let (tx, mut rx) = mpsc::channel(64);
        v.refuse_after(0, 429, Some("1"));
        for s in ["BTCUSDT", "ETHUSDT", "SOLUSDT"] {
            tokio::spawn(poll_open_interest(inner.clone(), format!("binance_usdm:{s}:perp").parse().unwrap(), tx.clone()));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let n = v.requests();
        assert!((1..=3).contains(&n), "one refusal at most per poll, then silence: {n}");
        assert!(pause.check().is_err());
        assert!(inner.fetch_server_time().await.unwrap_err().to_string().contains("on hold"));
        assert_eq!(v.requests(), n, "the clock waits too");
        v.recover();
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
        assert!(matches!(ev.payload, MdPayload::OpenInterest(OpenInterest { qty, .. }) if qty == dec!(5)), "{ev:?}");
    }

    #[tokio::test]
    #[ignore = "live network"]
    async fn live_smoke() {
        let md = BinanceUsdm::new(ConnectorConfig::default()).unwrap();
        super::super::smoke::run(&md, &["BTCUSDT", "ETHUSDT", "SOLUSDT", "XRPUSDT", "DOGEUSDT"], 45, true).await;
    }
}
