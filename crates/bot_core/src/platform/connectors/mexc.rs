//! MEXC spot, public REST polling (book + trades every second, see
//! [`super::spot`]). Trades have no id (`id: null`) and `isBuyerMaker = true`
//! means the seller was the taker. Per-pair maker fee: `makerCommission`
//! (fraction) on `/exchangeInfo`.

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

use super::gate::spot_symbols;
use super::spot::{poll_instrument, step_from_precision, SpotRest, SpotTrade, TRADE_PAGE};
use super::{
    de_dec, de_dec_opt, get_json, http_client, levels, measure_clock, requested, spawn_clock_task, venue_err, ClockOffset,
    ConnectorConfig, TimeSource,
};

const REST: &str = "https://api.mexc.com/api/v3";
const SUPPORTED: [Stream; 3] = [Stream::Book, Stream::Bbo, Stream::Trades];

/// MEXC spot connector (`mexc`).
pub struct MexcSpot {
    inner: Arc<Inner>,
}

struct Inner {
    venue: VenueId,
    http: reqwest::Client,
    clock: Arc<ClockOffset>,
    cfg: ConnectorConfig,
}

impl MexcSpot {
    /// # Errors
    /// HTTP client construction failure.
    pub fn new(cfg: ConnectorConfig) -> Result<Self, BotError> {
        Self::named(cfg, "mexc")
    }

    /// The same connector under another venue id, e.g. `mexc_spot` (the name of its fee file and of the
    /// `mdx_*` recording that `replay --md-tables mdx` reads).
    ///
    /// # Errors
    /// HTTP client construction failure, an invalid venue id.
    pub fn named(cfg: ConnectorConfig, venue: &str) -> Result<Self, BotError> {
        let inner = Inner { venue: VenueId::new(venue)?, http: http_client(&cfg)?, clock: Arc::new(ClockOffset::new()), cfg };
        Ok(Self { inner: Arc::new(inner) })
    }

    /// Instruments with the per-pair maker fee (fraction, `0` on most pairs).
    ///
    /// # Errors
    /// HTTP / decode failure.
    pub async fn instruments_with_fees(&self) -> Result<Vec<(Instrument, Option<Decimal>)>, BotError> {
        let i = &self.inner;
        let raw: ExchangeInfo = get_json(&i.http, &i.venue, &format!("{REST}/exchangeInfo")).await?;
        Ok(parse_symbols(&i.venue, raw.symbols))
    }
}

#[async_trait]
impl TimeSource for Inner {
    async fn fetch_server_time(&self) -> Result<DateTime<Utc>, BotError> {
        let t: RawTime = get_json(&self.http, &self.venue, &format!("{REST}/time")).await?;
        DateTime::from_timestamp_millis(t.server_time).ok_or_else(|| venue_err(&self.venue, "bad serverTime"))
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
        format!("{REST}/depth?symbol={symbol}&limit={depth}")
    }
    fn trades_url(&self, symbol: &str) -> String {
        format!("{REST}/trades?symbol={symbol}&limit={TRADE_PAGE}")
    }
    fn parse_book(&self, v: &serde_json::Value) -> Result<(BookSnapshot, Option<i64>), String> {
        parse_book(v)
    }
    fn parse_trades(&self, v: &serde_json::Value) -> Result<Vec<SpotTrade>, String> {
        parse_trades(v)
    }
}

#[async_trait]
impl MarketData for MexcSpot {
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

fn parse_book(v: &serde_json::Value) -> Result<(BookSnapshot, Option<i64>), String> {
    let raw: RawBook = serde_json::from_value(v.clone()).map_err(|e| format!("book: {e}"))?;
    let book = BookSnapshot { bids: levels(&raw.bids)?, asks: levels(&raw.asks)?, sequence: raw.last_update_id };
    Ok((book, raw.timestamp))
}

fn parse_trades(v: &serde_json::Value) -> Result<Vec<SpotTrade>, String> {
    let raw: Vec<RawTrade> = serde_json::from_value(v.clone()).map_err(|e| format!("trades: {e}"))?;
    Ok(raw
        .into_iter()
        .map(|t| {
            let aggressor = if t.is_buyer_maker { Side::Sell } else { Side::Buy };
            // No venue id: a stable synthetic one for the recorder.
            let trade_id = format!("{}-{}-{}", t.time, t.price, t.qty);
            SpotTrade { id: None, ts_ms: t.time, print: TradePrint { price: t.price, qty: t.qty, aggressor, trade_id } }
        })
        .collect())
}

fn parse_symbols(venue: &VenueId, raw: Vec<RawSymbol>) -> Vec<(Instrument, Option<Decimal>)> {
    raw.into_iter()
        .filter_map(|s| {
            let status = match (s.status.as_str(), s.is_spot_trading_allowed) {
                ("1", true) => InstrumentStatus::Trading,
                ("3", _) => InstrumentStatus::Delisted,
                _ => InstrumentStatus::Halted,
            };
            let inst = Instrument {
                id: InstrumentId::new(venue.clone(), s.symbol, Kind::Spot).ok()?,
                settle: s.quote_asset.clone(),
                base: s.base_asset,
                quote: s.quote_asset,
                tick_size: step_from_precision(s.quote_precision),
                lot_size: s.base_size_precision.filter(|d| !d.is_zero()).unwrap_or_else(|| step_from_precision(s.base_asset_precision)),
                min_notional: s.quote_amount_precision,
                contract_size: Decimal::ONE,
                funding_interval_h: None,
                status,
                listed_at: s.first_open_time.filter(|t| *t > 0).and_then(DateTime::from_timestamp_millis),
            };
            Some((inst, s.maker_commission))
        })
        .collect()
}

#[derive(Deserialize)]
struct RawTime {
    #[serde(rename = "serverTime")]
    server_time: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawBook {
    #[serde(default)]
    last_update_id: Option<u64>,
    #[serde(default)]
    timestamp: Option<i64>,
    bids: Vec<Vec<String>>,
    asks: Vec<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTrade {
    #[serde(deserialize_with = "de_dec")]
    price: Decimal,
    #[serde(deserialize_with = "de_dec")]
    qty: Decimal,
    time: i64,
    is_buyer_maker: bool,
}

#[derive(Deserialize)]
struct ExchangeInfo {
    symbols: Vec<RawSymbol>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSymbol {
    symbol: String,
    status: String,
    base_asset: String,
    quote_asset: String,
    #[serde(default)]
    is_spot_trading_allowed: bool,
    quote_precision: u32,
    base_asset_precision: u32,
    #[serde(default, deserialize_with = "de_dec_opt")]
    base_size_precision: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    quote_amount_precision: Option<Decimal>,
    #[serde(default, deserialize_with = "de_dec_opt")]
    maker_commission: Option<Decimal>,
    #[serde(default)]
    first_open_time: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Level;

    // Recorded 2026-12-07 from api.mexc.com.
    const BOOK: &str = r#"{"lastUpdateId": 88681083355, "bids": [["45956.62", "0.00948275"], ["45956.56", "0.08978004"]], "asks": [["45956.63", "0.01405530"], ["45956.70", "0.76258700"]], "timestamp": 1796598254718}"#;
    const TRADES: &str = r#"[{"id": null, "price": "45956.62", "qty": "0.00930478", "quoteQty": "427.6162386436", "time": 1796598254054, "isBuyerMaker": true, "isBestMatch": true, "tradeType": "ASK", "isRpi": false}, {"id": null, "price": "45956.63", "qty": "0.00166352", "quoteQty": "76.4497565024", "time": 1796598254055, "isBuyerMaker": false, "isBestMatch": true, "tradeType": "BID", "isRpi": false}]"#;
    const SYMBOLS: &str = r#"{"symbols":[{"symbol": "BTCUSDT", "status": "1", "baseAsset": "BTC", "baseAssetPrecision": 8, "quoteAsset": "USDT", "quotePrecision": 2, "quoteAssetPrecision": 2, "isSpotTradingAllowed": true, "quoteAmountPrecision": "1", "baseSizePrecision": "0.000001", "makerCommission": "0", "takerCommission": "0.0005", "firstOpenTime": 1506787200000},
        {"symbol": "OLDUSDT", "status": "3", "baseAsset": "OLD", "baseAssetPrecision": 2, "quoteAsset": "USDT", "quotePrecision": 5, "isSpotTradingAllowed": false, "baseSizePrecision": "0", "makerCommission": "0.001"}]}"#;

    #[test]
    fn should_parse_book_with_update_id_and_timestamp() {
        let (b, ts) = parse_book(&serde_json::from_str(BOOK).unwrap()).unwrap();
        assert_eq!(b.bids[0], Level::new(dec!(45956.62), dec!(0.00948275)));
        assert_eq!(b.asks[1], Level::new(dec!(45956.70), dec!(0.76258700)));
        assert_eq!((b.sequence, ts), (Some(88_681_083_355), Some(1_796_598_254_718)));
    }

    #[test]
    fn should_map_buyer_maker_to_sell_aggressor_without_ids() {
        let t = parse_trades(&serde_json::from_str(TRADES).unwrap()).unwrap();
        assert_eq!((t[0].id, t[0].ts_ms, t[0].print.aggressor), (None, 1_796_598_254_054, Side::Sell));
        assert_eq!(t[1].print.aggressor, Side::Buy);
        assert_eq!(t[0].print.trade_id, "1796598254054-45956.62-0.00930478");
    }

    #[test]
    fn should_parse_symbols_with_steps_and_maker_fee() {
        let raw: ExchangeInfo = serde_json::from_str(SYMBOLS).unwrap();
        let v = parse_symbols(&VenueId::new("mexc").unwrap(), raw.symbols);
        let (btc, fee) = &v[0];
        assert_eq!(btc.id.to_string(), "mexc:BTCUSDT:spot");
        assert_eq!((btc.tick_size, btc.lot_size, btc.min_notional), (dec!(0.01), dec!(0.000001), Some(dec!(1))));
        assert_eq!((*fee, btc.status), (Some(dec!(0)), InstrumentStatus::Trading));
        assert_eq!((v[1].0.status, v[1].0.lot_size, v[1].1), (InstrumentStatus::Delisted, dec!(0.01), Some(dec!(0.001))));
    }

    #[tokio::test]
    #[ignore = "live network"]
    async fn live_smoke() {
        let md = MexcSpot::new(ConnectorConfig::default()).unwrap();
        // Side not asserted: on 2026-12-07 MEXC public prints agreed with the tick
        // rule only 93/176 and with the book ~50 % (Gate 301/354 the same way).
        super::super::smoke::run(&md, &["BTCUSDT", "ETHUSDT"], 20, false).await;
    }
}
