//! Gate spot, public REST polling (book + trades every second, see
//! [`super::spot`]). Trades carry ids (`side` = taker side) and fractional
//! `create_time_ms`; the book carries an update `id` with `with_id=true`.
//! Per-pair maker fee: `fee` in percent on `/spot/currency_pairs`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::market::{
    BookSnapshot, Instrument, InstrumentId, InstrumentStatus, Kind, MarketData, MdEvent, Stream, Subscription, TradePrint,
    VenueId,
};
use shared_core::types::{BotError, Side};
use tokio::sync::mpsc;
use tracing::warn;

use super::spot::{from_secs, ms_from_str, poll_instrument, step_from_precision, SpotRest, SpotTrade, TRADE_PAGE};
use super::{
    de_dec, de_dec_opt, de_i64_opt, get_json, http_client, levels, measure_clock, requested, spawn_clock_task, venue_err,
    ClockOffset, ConnectorConfig, TimeSource,
};

const REST: &str = "https://api.gateio.ws/api/v4";
const SUPPORTED: [Stream; 3] = [Stream::Book, Stream::Bbo, Stream::Trades];

/// Gate spot connector (`gate`).
pub struct GateSpot {
    inner: Arc<Inner>,
}

struct Inner {
    venue: VenueId,
    http: reqwest::Client,
    clock: Arc<ClockOffset>,
    cfg: ConnectorConfig,
}

impl GateSpot {
    /// # Errors
    /// HTTP client construction failure.
    pub fn new(cfg: ConnectorConfig) -> Result<Self, BotError> {
        let inner = Inner { venue: VenueId::new("gate")?, http: http_client(&cfg)?, clock: Arc::new(ClockOffset::new()), cfg };
        Ok(Self { inner: Arc::new(inner) })
    }

    /// Instruments with the per-pair maker fee (fraction, `0.002` = 20 bps).
    ///
    /// # Errors
    /// HTTP / decode failure.
    pub async fn instruments_with_fees(&self) -> Result<Vec<(Instrument, Option<Decimal>)>, BotError> {
        let i = &self.inner;
        let raw: Vec<RawPair> = get_json(&i.http, &i.venue, &format!("{REST}/spot/currency_pairs")).await?;
        Ok(parse_pairs(&i.venue, raw))
    }
}

#[async_trait]
impl TimeSource for Inner {
    async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError> {
        let t: RawTime = get_json(&self.http, &self.venue, &format!("{REST}/spot/time")).await?;
        DateTime::from_timestamp_millis(t.server_time).ok_or_else(|| venue_err(&self.venue, "bad server_time"))
    }
    fn clock(&self) -> &ClockOffset {
        &self.clock
    }
    fn venue_id(&self) -> &VenueId {
        &self.venue
    }
}

impl SpotRest for Inner {
    fn http(&self) -> &reqwest::Client {
        &self.http
    }
    fn book_url(&self, symbol: &str, depth: usize) -> String {
        format!("{REST}/spot/order_book?currency_pair={symbol}&limit={depth}&with_id=true")
    }
    fn trades_url(&self, symbol: &str) -> String {
        format!("{REST}/spot/trades?currency_pair={symbol}&limit={TRADE_PAGE}")
    }
    fn parse_book(&self, v: &serde_json::Value) -> Result<(BookSnapshot, Option<i64>), String> {
        parse_book(v)
    }
    fn parse_trades(&self, v: &serde_json::Value) -> Result<Vec<SpotTrade>, String> {
        parse_trades(v)
    }
}

#[async_trait]
impl MarketData for GateSpot {
    fn venue(&self) -> &VenueId {
        &self.inner.venue
    }

    fn supported_streams(&self) -> &[Stream] {
        &SUPPORTED
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
        Ok(self.instruments_with_fees().await?.into_iter().map(|(i, _)| i).collect())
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
        for id in ids {
            tokio::spawn(poll_instrument(Arc::clone(&self.inner), id, streams.clone(), i.cfg.book_depth, tx.clone()));
        }
        Ok(rx)
    }
}

/// Validates a subscription for a spot venue.
pub(crate) fn spot_symbols(venue: &VenueId, sub: &Subscription) -> Result<Vec<InstrumentId>, BotError> {
    let mut out: Vec<InstrumentId> = Vec::new();
    for id in &sub.instruments {
        if &id.venue != venue || id.kind != Kind::Spot {
            return Err(BotError::ConfigError(format!("{id} is not a {venue} spot pair")));
        }
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    Ok(out)
}

fn parse_book(v: &serde_json::Value) -> Result<(BookSnapshot, Option<i64>), String> {
    let raw: RawBook = serde_json::from_value(v.clone()).map_err(|e| format!("book: {e}"))?;
    let book = BookSnapshot { bids: levels(&raw.bids)?, asks: levels(&raw.asks)?, sequence: raw.id.and_then(|i| u64::try_from(i).ok()) };
    Ok((book, raw.current))
}

fn parse_trades(v: &serde_json::Value) -> Result<Vec<SpotTrade>, String> {
    let raw: Vec<RawTrade> = serde_json::from_value(v.clone()).map_err(|e| format!("trades: {e}"))?;
    Ok(raw
        .into_iter()
        .filter_map(|t| {
            let ts_ms = ms_from_str(&t.create_time_ms)?;
            let aggressor = if t.side == "sell" { Side::Sell } else { Side::Buy };
            let id = t.id.parse::<i64>().ok();
            Some(SpotTrade { id, ts_ms, print: TradePrint { price: t.price, qty: t.amount, aggressor, trade_id: t.id } })
        })
        .collect())
}

fn parse_pairs(venue: &VenueId, raw: Vec<RawPair>) -> Vec<(Instrument, Option<Decimal>)> {
    raw.into_iter()
        .filter_map(|p| {
            let status = match p.trade_status.as_str() {
                "tradable" => InstrumentStatus::Trading,
                "delisted" => InstrumentStatus::Delisted,
                _ => InstrumentStatus::Halted,
            };
            let inst = Instrument {
                id: InstrumentId::new(venue.clone(), p.id, Kind::Spot).ok()?,
                settle: p.quote.clone(),
                base: p.base,
                quote: p.quote,
                tick_size: step_from_precision(p.precision),
                lot_size: step_from_precision(p.amount_precision),
                min_notional: p.min_quote_amount,
                contract_size: Decimal::ONE,
                funding_interval_h: None,
                status,
                listed_at: p.buy_start.filter(|t| *t > 0).and_then(from_secs),
            };
            // `fee` is a percent: "0.2" = 0.2 % = 0.002.
            Some((inst, p.fee.map(|f| f / Decimal::ONE_HUNDRED)))
        })
        .collect()
}

#[derive(Deserialize)]
struct RawTime {
    server_time: i64,
}

#[derive(Deserialize)]
struct RawBook {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    current: Option<i64>,
    bids: Vec<Vec<String>>,
    asks: Vec<Vec<String>>,
}

#[derive(Deserialize)]
struct RawTrade {
    id: String,
    create_time_ms: String,
    side: String,
    #[serde(deserialize_with = "de_dec")]
    amount: Decimal,
    #[serde(deserialize_with = "de_dec")]
    price: Decimal,
}

#[derive(Deserialize)]
struct RawPair {
    id: String,
    base: String,
    quote: String,
    #[serde(default, deserialize_with = "de_dec_opt")]
    fee: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    min_quote_amount: Option<Decimal>,
    amount_precision: u32,
    precision: u32,
    trade_status: String,
    #[serde(default, deserialize_with = "de_i64_opt")]
    buy_start: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Level;

    // Recorded 2026-12-07 from api.gateio.ws.
    const BOOK: &str = r#"{"id": 42500702474, "current": 1796598251957, "update": 1796598251955, "asks": [["45962.4", "0.01"], ["45967.4", "0.004814"]], "bids": [["45962.3", "0.063926"], ["45961.2", "0.0005"]]}"#;
    const TRADES: &str = r#"[{"id": "239109664", "create_time": "1796598249", "create_time_ms": "1796598249476.296000", "currency_pair": "BTC_USDT", "side": "sell", "amount": "0.000245", "price": "45976.5", "sequence_id": "239109664"}, {"id": "239109663", "create_time": "1796598249", "create_time_ms": "1796598249476.285000", "currency_pair": "BTC_USDT", "side": "buy", "amount": "0.002722", "price": "45977.1", "sequence_id": "239109663"}]"#;
    const PAIR: &str = r#"[{"id": "BTC_USDT", "base": "BTC", "base_name": "Bitcoin", "quote": "USDT", "quote_name": "Tether", "fee": "0.2", "min_base_amount": "0.000001", "min_quote_amount": "3", "amount_precision": 6, "precision": 1, "trade_status": "tradable", "sell_start": 0, "buy_start": 0, "type": "normal"},
        {"id": "NEW_USDT", "base": "NEW", "quote": "USDT", "fee": "0.1", "amount_precision": 2, "precision": 6, "trade_status": "untradable", "buy_start": 1796000000}]"#;

    #[test]
    fn should_parse_book_with_id_and_server_time() {
        let (b, ts) = parse_book(&serde_json::from_str(BOOK).unwrap()).unwrap();
        assert_eq!(b.bids[0], Level::new(dec!(45962.3), dec!(0.063926)));
        assert_eq!(b.asks[1], Level::new(dec!(45967.4), dec!(0.004814)));
        assert_eq!((b.sequence, ts), (Some(42_500_702_474), Some(1_796_598_251_957)));
    }

    #[test]
    fn should_parse_trades_with_taker_side_and_fractional_ms() {
        let t = parse_trades(&serde_json::from_str(TRADES).unwrap()).unwrap();
        assert_eq!(t[0].id, Some(239_109_664));
        assert_eq!(t[0].ts_ms, 1_796_598_249_476);
        assert_eq!(t[0].print, TradePrint { price: dec!(45976.5), qty: dec!(0.000245), aggressor: Side::Sell, trade_id: "239109664".into() });
        assert_eq!(t[1].print.aggressor, Side::Buy);
    }

    #[test]
    fn should_parse_pairs_with_precision_steps_and_maker_fee() {
        let v = parse_pairs(&VenueId::new("gate").unwrap(), serde_json::from_str(PAIR).unwrap());
        let (btc, fee) = &v[0];
        assert_eq!(btc.id.to_string(), "gate:BTC_USDT:spot");
        assert_eq!((btc.tick_size, btc.lot_size, btc.min_notional), (dec!(0.1), dec!(0.000001), Some(dec!(3))));
        assert_eq!((*fee, btc.listed_at), (Some(dec!(0.002)), None));
        assert_eq!(v[1].0.status, InstrumentStatus::Halted);
        assert_eq!(v[1].0.listed_at.unwrap().timestamp(), 1_796_000_000);
    }

    #[test]
    fn should_reject_perps_in_a_spot_subscription() {
        let v = VenueId::new("gate").unwrap();
        let sub = |s: &str| Subscription { instruments: vec![s.parse().unwrap()], streams: vec![Stream::Book] };
        assert!(spot_symbols(&v, &sub("gate:BTC_USDT:spot")).is_ok());
        assert!(spot_symbols(&v, &sub("gate:BTC_USDT:perp")).is_err());
    }

    #[tokio::test]
    #[ignore = "live network"]
    async fn live_smoke() {
        let md = GateSpot::new(ConnectorConfig::default()).unwrap();
        let fees = md.instruments_with_fees().await.unwrap();
        assert!(fees.iter().any(|(i, f)| i.id.symbol == "BTC_USDT" && f.is_some()));
        super::super::smoke::run(&md, &["BTC_USDT", "ETH_USDT"], 20, true).await;
    }
}
