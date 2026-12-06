//! OKX v5 USDT-margined swaps (linear perps), public data.
//!
//! Channels: `books5` (full 5-level snapshot per push), `bbo-tbt`, `trades`
//! (`side` = taker side), `funding-rate`, `mark-price`, `open-interest` (`oi`
//! in contracts, `oiUsd`), `liquidation-orders` (all SWAP, filtered here;
//! `side` = side of the liquidation order). Sizes are in contracts; see
//! [`Instrument::contract_size`]. Keep-alive: text `ping` every 20 s. Port 443:
//! OKX retires 8443 (notice 64010, 2026-12-07). REST needs a `User-Agent`.

use std::collections::HashSet;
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
    run_ws, spawn_clock_task, stale_for, venue_err, ClockOffset, ConnectorConfig, TimeSource, Wanted, WsParser, WsSpec,
};

const REST: &str = "https://www.okx.com";
const WS: &str = "wss://ws.okx.com:443/ws/v5/public";
const PING_EVERY: Duration = Duration::from_secs(20);

const SUPPORTED: [Stream; 7] = Stream::ALL;

/// OKX swap connector (`okx_swap`).
pub struct OkxSwap {
    inner: Arc<Inner>,
}

struct Inner {
    venue: VenueId,
    http: reqwest::Client,
    clock: Arc<ClockOffset>,
    cfg: ConnectorConfig,
}

impl OkxSwap {
    /// # Errors
    /// HTTP client construction failure.
    pub fn new(cfg: ConnectorConfig) -> Result<Self, BotError> {
        let inner = Inner { venue: VenueId::new("okx_swap")?, http: http_client(&cfg)?, clock: Arc::new(ClockOffset::new()), cfg };
        Ok(Self { inner: Arc::new(inner) })
    }
}

#[async_trait]
impl TimeSource for Inner {
    async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError> {
        let r: Rest<RawTime> = get_json(&self.http, &self.venue, &format!("{REST}/api/v5/public/time")).await?;
        r.data.first().and_then(|t| DateTime::from_timestamp_millis(t.ts)).ok_or_else(|| venue_err(&self.venue, "bad time"))
    }
    fn clock(&self) -> &ClockOffset {
        &self.clock
    }
    fn venue_id(&self) -> &VenueId {
        &self.venue
    }
}

#[async_trait]
impl MarketData for OkxSwap {
    fn venue(&self) -> &VenueId {
        &self.inner.venue
    }

    fn supported_streams(&self) -> &[Stream] {
        &SUPPORTED
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
        let i = &self.inner;
        let r: Rest<RawInstrument> = get_json(&i.http, &i.venue, &format!("{REST}/api/v5/public/instruments?instType=SWAP")).await?;
        if r.code != "0" {
            return Err(venue_err(&i.venue, format!("instruments code {}: {}", r.code, r.msg)));
        }
        Ok(parse_instruments(&i.venue, r.data))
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
            let parser = OkxParser { wanted: Wanted::new(&ids, streams.iter().copied()) };
            tokio::spawn(run_ws(spec, parser, Arc::clone(&i.clock), tx.clone(), i.cfg.clone()));
        }
        Ok(rx)
    }
}

fn ws_specs(ids: &[InstrumentId], streams: &HashSet<Stream>, cfg: &ConnectorConfig) -> Vec<WsSpec> {
    let per_symbol = [
        (Stream::Book, "books5"),
        (Stream::Bbo, "bbo-tbt"),
        (Stream::Trades, "trades"),
        (Stream::Funding, "funding-rate"),
        (Stream::Mark, "mark-price"),
        (Stream::OpenInterest, "open-interest"),
    ];
    let mut args: Vec<(serde_json::Value, Vec<(InstrumentId, Stream)>)> = Vec::new();
    for id in ids {
        for (stream, channel) in per_symbol {
            if streams.contains(&stream) {
                args.push((serde_json::json!({ "channel": channel, "instId": id.symbol }), vec![(id.clone(), stream)]));
            }
        }
    }
    let mut specs: Vec<WsSpec> = chunk(&args, cfg.topics_per_socket)
        .into_iter()
        .enumerate()
        .map(|(n, group)| spec(n, &group, cfg))
        .collect();
    // One channel for every swap; rides on the first socket (or its own).
    if streams.contains(&Stream::Liquidations) && !ids.is_empty() {
        let liq = (
            serde_json::json!({ "channel": "liquidation-orders", "instType": "SWAP" }),
            ids.iter().map(|id| (id.clone(), Stream::Liquidations)).collect(),
        );
        if specs.is_empty() {
            specs.push(spec(0, &[liq], cfg));
        } else {
            let first = &mut specs[0];
            first.subscribe.push(subscribe_frame(&[&liq.0]));
            first.covers.extend(liq.1);
        }
    }
    specs
}

fn subscribe_frame(args: &[&serde_json::Value]) -> String {
    serde_json::json!({ "op": "subscribe", "args": args }).to_string()
}

fn spec(n: usize, group: &[(serde_json::Value, Vec<(InstrumentId, Stream)>)], cfg: &ConnectorConfig) -> WsSpec {
    let covers: Vec<(InstrumentId, Stream)> = group.iter().flat_map(|(_, c)| c.iter().cloned()).collect();
    let kinds: HashSet<Stream> = covers.iter().map(|(_, s)| *s).collect();
    let args: Vec<&serde_json::Value> = group.iter().map(|(a, _)| a).collect();
    WsSpec {
        label: format!("okx_swap#{n}"),
        url: WS.to_string(),
        subscribe: vec![subscribe_frame(&args)],
        ping: Some((PING_EVERY, "ping".to_string())),
        stale_after: stale_for(&kinds, cfg),
        covers,
    }
}

// ---------- parser ----------

struct OkxParser {
    wanted: Wanted,
}

impl OkxParser {
    fn rows<T: serde::de::DeserializeOwned>(text: &str) -> Vec<T> {
        match serde_json::from_str::<Push<T>>(text) {
            Ok(p) => p.data,
            Err(e) => {
                debug!(error = %e, "okx_swap: bad payload");
                Vec::new()
            }
        }
    }
}

impl WsParser for OkxParser {
    fn parse(&mut self, text: &str, local: DateTime<Utc>, clock: &ClockOffset, out: &mut Vec<MdEvent>) -> Result<(), String> {
        if text == "pong" {
            return Ok(());
        }
        let head: Head = match serde_json::from_str(text) {
            Ok(h) => h,
            Err(e) => {
                debug!(error = %e, "okx_swap: unparsed frame");
                return Ok(());
            }
        };
        if let Some(ev) = head.event {
            if ev == "error" {
                warn!(code = %head.code.unwrap_or_default(), msg = %head.msg.unwrap_or_default(), "okx_swap: request rejected");
            }
            return Ok(());
        }
        let (Some(arg), true) = (head.arg, head.has_data) else { return Ok(()) };
        let w = &self.wanted;
        let inst = arg.inst_id.unwrap_or_default();
        let mut push = |id: &InstrumentId, ts: Option<i64>, p: MdPayload| out.push(event(id, ts, local, clock, p));
        match arg.channel.as_str() {
            "books5" => {
                let Some(id) = w.get(&inst, Stream::Book) else { return Ok(()) };
                for b in Self::rows::<RawBook>(text) {
                    let book = BookSnapshot { bids: levels(&b.bids)?, asks: levels(&b.asks)?, sequence: b.seq_id.and_then(|s| u64::try_from(s).ok()) };
                    push(id, b.ts, MdPayload::Book(book));
                }
            }
            "bbo-tbt" => {
                let Some(id) = w.get(&inst, Stream::Bbo) else { return Ok(()) };
                for b in Self::rows::<RawBook>(text) {
                    let (bids, asks) = (levels(&b.bids)?, levels(&b.asks)?);
                    if let (Some(bid), Some(ask)) = (bids.first(), asks.first()) {
                        push(id, b.ts, MdPayload::Bbo(Bbo { bid: bid.price, bid_size: bid.size, ask: ask.price, ask_size: ask.size }));
                    }
                }
            }
            "trades" => {
                for t in Self::rows::<RawTrade>(text) {
                    if let Some(id) = w.get(&t.inst_id, Stream::Trades) {
                        let aggressor = if t.side == "sell" { Side::Sell } else { Side::Buy };
                        push(id, t.ts, MdPayload::Trade(TradePrint { price: t.px, qty: t.sz, aggressor, trade_id: t.trade_id }));
                    }
                }
            }
            "funding-rate" => {
                for f in Self::rows::<RawFunding>(text) {
                    if let (Some(id), Some(rate)) = (w.get(&f.inst_id, Stream::Funding), f.funding_rate) {
                        let funding_time = f.funding_time.filter(|t| *t > 0).and_then(DateTime::from_timestamp_millis);
                        push(id, f.ts, MdPayload::Funding(Funding { rate, funding_time, predicted: true }));
                    }
                }
            }
            "mark-price" => {
                for m in Self::rows::<RawMark>(text) {
                    if let Some(id) = w.get(&m.inst_id, Stream::Mark) {
                        push(id, m.ts, MdPayload::Mark(Mark { mark: m.mark_px, index: None }));
                    }
                }
            }
            "open-interest" => {
                for o in Self::rows::<RawOi>(text) {
                    if let Some(id) = w.get(&o.inst_id, Stream::OpenInterest) {
                        push(id, o.ts, MdPayload::OpenInterest(OpenInterest { qty: o.oi, notional: o.oi_usd }));
                    }
                }
            }
            "liquidation-orders" => {
                for l in Self::rows::<RawLiq>(text) {
                    let Some(id) = w.get(&l.inst_id, Stream::Liquidations) else { continue };
                    for d in l.details {
                        let side = if d.side == "sell" { Side::Sell } else { Side::Buy };
                        push(id, d.ts, MdPayload::Liquidation(Liquidation { side, price: d.bk_px, qty: d.sz }));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

// ---------- wire types ----------

#[derive(Deserialize)]
struct Head {
    event: Option<String>,
    code: Option<String>,
    msg: Option<String>,
    arg: Option<Arg>,
    #[serde(default, rename = "data", deserialize_with = "present")]
    has_data: bool,
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    serde::de::IgnoredAny::deserialize(d).map(|_| true)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Arg {
    channel: String,
    inst_id: Option<String>,
}

#[derive(Deserialize)]
struct Push<T> {
    data: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawBook {
    asks: Vec<Vec<String>>,
    bids: Vec<Vec<String>>,
    #[serde(default, deserialize_with = "de_i64_opt")]
    ts: Option<i64>,
    #[serde(default)]
    seq_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTrade {
    inst_id: String,
    trade_id: String,
    #[serde(deserialize_with = "de_dec")]
    px: Decimal,
    #[serde(deserialize_with = "de_dec")]
    sz: Decimal,
    side: String,
    #[serde(default, deserialize_with = "de_i64_opt")]
    ts: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFunding {
    inst_id: String,
    #[serde(default, deserialize_with = "de_dec_opt")]
    funding_rate: Option<Decimal>,
    #[serde(default, deserialize_with = "de_i64_opt")]
    funding_time: Option<i64>,
    #[serde(default, deserialize_with = "de_i64_opt")]
    ts: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMark {
    inst_id: String,
    #[serde(deserialize_with = "de_dec")]
    mark_px: Decimal,
    #[serde(default, deserialize_with = "de_i64_opt")]
    ts: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawOi {
    inst_id: String,
    #[serde(deserialize_with = "de_dec")]
    oi: Decimal,
    #[serde(default, deserialize_with = "de_dec_opt")]
    oi_usd: Option<Decimal>,
    #[serde(default, deserialize_with = "de_i64_opt")]
    ts: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLiq {
    inst_id: String,
    details: Vec<RawLiqDetail>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLiqDetail {
    side: String,
    #[serde(deserialize_with = "de_dec")]
    bk_px: Decimal,
    #[serde(deserialize_with = "de_dec")]
    sz: Decimal,
    #[serde(default, deserialize_with = "de_i64_opt")]
    ts: Option<i64>,
}

#[derive(Deserialize)]
struct Rest<T> {
    code: String,
    #[serde(default)]
    msg: String,
    data: Vec<T>,
}

#[derive(Deserialize)]
struct RawTime {
    #[serde(deserialize_with = "de_i64")]
    ts: i64,
}

fn de_i64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    de_i64_opt(d)?.ok_or_else(|| serde::de::Error::custom("empty integer"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInstrument {
    inst_id: String,
    ct_type: String,
    #[serde(deserialize_with = "de_dec")]
    ct_val: Decimal,
    #[serde(default, deserialize_with = "de_dec_opt")]
    ct_mult: Option<Decimal>,
    ct_val_ccy: String,
    settle_ccy: String,
    #[serde(deserialize_with = "de_dec")]
    tick_sz: Decimal,
    #[serde(deserialize_with = "de_dec")]
    lot_sz: Decimal,
    state: String,
    #[serde(default, deserialize_with = "de_i64_opt")]
    list_time: Option<i64>,
}

/// Linear swaps only: inverse contracts are sized in USD and settle in coin,
/// which `Instrument::notional` does not model.
fn parse_instruments(venue: &VenueId, data: Vec<RawInstrument>) -> Vec<Instrument> {
    data.into_iter()
        .filter(|r| r.ct_type == "linear")
        .filter_map(|r| {
            let quote = r.inst_id.split('-').nth(1)?.to_string();
            let status = match r.state.as_str() {
                "live" => InstrumentStatus::Trading,
                "preopen" => InstrumentStatus::PreLaunch,
                "expired" => InstrumentStatus::Delisted,
                _ => InstrumentStatus::Halted,
            };
            Some(Instrument {
                id: InstrumentId::new(venue.clone(), r.inst_id.clone(), Kind::Perp).ok()?,
                base: r.ct_val_ccy,
                quote,
                settle: r.settle_ccy,
                tick_size: r.tick_sz,
                lot_size: r.lot_sz,
                min_notional: None,
                contract_size: r.ct_val * r.ct_mult.unwrap_or(Decimal::ONE),
                // Not in the instrument list (8 h or 4 h); the funding-rate
                // channel's fundingTime / nextFundingTime spacing tells.
                funding_interval_h: None,
                status,
                listed_at: r.list_time.filter(|t| *t > 0).and_then(DateTime::from_timestamp_millis),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Level;

    // Recorded 2026-12-07 from ws.okx.com/ws/v5/public.
    const BOOKS5: &str = r#"{"arg":{"channel":"books5","instId":"BTC-USDT-SWAP"},"data":[{"asks":[["45698.6","31.25","0","12"],["45698.7","0.02","0","2"]],"bids":[["45698.5","40.69","0","5"],["45698.4","0.02","0","2"]],"instId":"BTC-USDT-SWAP","ts":"1796597446503","seqId":362633539856}]}"#;
    const BBO: &str = r#"{"arg":{"channel":"bbo-tbt","instId":"BTC-USDT-SWAP"},"data":[{"asks":[["45698.6","31.25","0","12"]],"bids":[["45698.5","40.69","0","5"]],"ts":"1796597446503","seqId":362633539856}]}"#;
    const TRADES: &str = r#"{"arg":{"channel":"trades","instId":"BTC-USDT-SWAP"},"data":[{"instId":"BTC-USDT-SWAP","tradeId":"3236595941","px":"45698.5","sz":"8.75","side":"sell","ts":"1796597446293","count":"7","source":"0","seqId":362633539122}]}"#;
    const FUNDING: &str = r#"{"arg":{"channel":"funding-rate","instId":"BTC-USDT-SWAP"},"data":[{"formulaType":"withRate","fundingRate":"0.0000242302917357","fundingTime":"1796601600000","impactValue":"20000.0000000000000000","instId":"BTC-USDT-SWAP","instType":"SWAP","interestRate":"0.0001000000000000","maxFundingRate":"0.00375","method":"current_period","minFundingRate":"-0.00375","nextFundingRate":"","nextFundingTime":"1796630400000","premium":"-0.0004838798963562","prevFundingTime":"1796572800000","settFundingRate":"-0.0000546715101211","settState":"settled","ts":"1796597430801"}]}"#;
    const MARK: &str = r#"{"arg":{"channel":"mark-price","instId":"BTC-USDT-SWAP"},"data":[{"instId":"BTC-USDT-SWAP","instType":"SWAP","markPx":"45697.8","ts":"1796597446203"}]}"#;
    const OI: &str = r#"{"arg":{"channel":"open-interest","instId":"BTC-USDT-SWAP"},"data":[{"instId":"BTC-USDT-SWAP","instType":"SWAP","oi":"3054329.81000000815","oiCcy":"30543.2981000000815","oiUsd":"1395727930.28627372428105","ts":"1796597437386"}]}"#;
    const LIQ_OTHER: &str = r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":[{"details":[{"bkLoss":"0","bkPx":"0.04159","ccy":"","posSide":"long","side":"sell","sz":"4","ts":"1796597449944"}],"instFamily":"JELLYJELLY-USDT","instId":"JELLYJELLY-USDT-SWAP","instType":"SWAP","uly":"JELLYJELLY-USDT"}]}"#;
    const ACK: &str = r#"{"event":"subscribe","arg":{"channel":"books5","instId":"BTC-USDT-SWAP"},"connId":"1b34e9ac"}"#;
    const NOTICE: &str = r#"{"event":"notice","msg":"WebSocket port 8443 will be retired soon. Please migrate to port 443.","code":"64010","connId":"1b34e9ac"}"#;

    fn parse_all(frames: &[&str]) -> Vec<MdEvent> {
        let id: InstrumentId = "okx_swap:BTC-USDT-SWAP:perp".parse().unwrap();
        let mut p = OkxParser { wanted: Wanted::new(&[id], Stream::ALL) };
        let clock = ClockOffset::new();
        let mut out = Vec::new();
        for f in frames {
            p.parse(f, Utc::now(), &clock, &mut out).unwrap();
        }
        out
    }

    #[test]
    fn should_parse_books5_in_contracts_with_seq() {
        let ev = &parse_all(&[BOOKS5])[0];
        let MdPayload::Book(b) = &ev.payload else { panic!() };
        assert_eq!(b.bids[0], Level::new(dec!(45698.5), dec!(40.69)));
        assert_eq!(b.asks[1], Level::new(dec!(45698.7), dec!(0.02)));
        assert_eq!(b.sequence, Some(362_633_539_856));
        assert_eq!(ev.ts_exchange.timestamp_millis(), 1_796_597_446_503);
    }

    #[test]
    fn should_parse_bbo_trades_mark_and_oi() {
        let evs = parse_all(&[BBO, TRADES, MARK, OI]);
        assert_eq!(evs[0].payload, MdPayload::Bbo(Bbo { bid: dec!(45698.5), bid_size: dec!(40.69), ask: dec!(45698.6), ask_size: dec!(31.25) }));
        assert_eq!(
            evs[1].payload,
            MdPayload::Trade(TradePrint { price: dec!(45698.5), qty: dec!(8.75), aggressor: Side::Sell, trade_id: "3236595941".into() })
        );
        assert_eq!(evs[2].payload, MdPayload::Mark(Mark { mark: dec!(45697.8), index: None }));
        assert_eq!(
            evs[3].payload,
            MdPayload::OpenInterest(OpenInterest { qty: dec!(3054329.81000000815), notional: Some(dec!(1395727930.28627372428105)) })
        );
    }

    #[test]
    fn should_parse_current_funding_as_predicted_for_its_settlement() {
        let MdPayload::Funding(f) = parse_all(&[FUNDING])[0].payload else { panic!() };
        assert_eq!(f.rate, dec!(0.0000242302917357));
        assert!(f.predicted);
        assert_eq!(f.funding_time.unwrap().timestamp_millis(), 1_796_601_600_000);
    }

    #[test]
    fn should_filter_liquidations_to_subscribed_swaps() {
        assert!(parse_all(&[LIQ_OTHER]).is_empty());
        let mine = LIQ_OTHER.replace("JELLYJELLY-USDT-SWAP", "BTC-USDT-SWAP");
        assert_eq!(parse_all(&[&mine])[0].payload, MdPayload::Liquidation(Liquidation { side: Side::Sell, price: dec!(0.04159), qty: dec!(4) }));
    }

    #[test]
    fn should_ignore_acks_notices_and_pong() {
        assert!(parse_all(&[ACK, NOTICE, "pong"]).is_empty());
    }

    #[test]
    fn should_put_liquidations_once_on_the_first_socket() {
        let ids: Vec<InstrumentId> = ["BTC-USDT-SWAP", "ETH-USDT-SWAP"].iter().map(|s| format!("okx_swap:{s}:perp").parse().unwrap()).collect();
        let cfg = ConnectorConfig { topics_per_socket: 6, ..ConnectorConfig::default() };
        let specs = ws_specs(&ids, &Stream::ALL.into_iter().collect(), &cfg);
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].subscribe.len(), 2);
        assert!(specs[0].subscribe[1].contains("liquidation-orders"));
        assert_eq!(specs[0].covers.len(), 8);
        assert_eq!(specs[1].subscribe.len(), 1);
    }

    #[test]
    fn should_parse_linear_swaps_with_contract_size() {
        let raw = r#"[{"instId":"BTC-USDT-SWAP","ctType":"linear","ctVal":"0.01","ctMult":"1","ctValCcy":"BTC","settleCcy":"USDT","tickSz":"0.1","lotSz":"0.01","state":"live","listTime":"1573557408000"},
                      {"instId":"BTC-USD-SWAP","ctType":"inverse","ctVal":"100","ctMult":"1","ctValCcy":"USD","settleCcy":"BTC","tickSz":"0.1","lotSz":"1","state":"live","listTime":"1573557408000"}]"#;
        let v = parse_instruments(&VenueId::new("okx_swap").unwrap(), serde_json::from_str(raw).unwrap());
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].base.as_str(), v[0].quote.as_str(), v[0].settle.as_str()), ("BTC", "USDT", "USDT"));
        assert_eq!((v[0].contract_size, v[0].tick_size, v[0].lot_size), (dec!(0.01), dec!(0.1), dec!(0.01)));
        assert_eq!(v[0].notional(dec!(10), dec!(100000)), dec!(10000));
    }

    #[tokio::test]
    #[ignore = "live network"]
    async fn live_smoke() {
        let md = OkxSwap::new(ConnectorConfig::default()).unwrap();
        super::super::smoke::run(&md, &["BTC-USDT-SWAP", "ETH-USDT-SWAP", "SOL-USDT-SWAP", "XRP-USDT-SWAP", "DOGE-USDT-SWAP"], 45, true).await;
    }
}
