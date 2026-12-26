//! Public Polymarket market data (S5-C01). Read-only: CLOB REST
//! (`/rewards/markets/multi`, `/book`) and the CLOB `market` WebSocket. No
//! keys, no signing, no order entry - this module cannot trade.

use std::str::FromStr;
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use super::types::{BookSide, PmMarket, RewardParams, TakerSide};

pub const CLOB: &str = "https://clob.polymarket.com";
/// PM-07: the Data API, for `/v2/resolutions`
/// (docs.polymarket.com/api-reference/markets/get-resolution-state).
pub const DATA_API: &str = "https://data-api.polymarket.com";
/// Condition ids `/v2/resolutions` takes in one request.
pub const MAX_RESOLUTION_IDS: usize = 20;
/// PM-07: the Gamma API, read only to show which token is outcome 0 of a resolved market: `clobTokenIds` is in outcome
/// order, index 0 = YES (docs.polymarket.com/market-data/market-details).
pub const GAMMA_API: &str = "https://gamma-api.polymarket.com";
pub const WS_URL: &str = "wss://ws-subscriptions-clob.polymarket.com/ws/market";
const USER_AGENT: &str = "mm-research/1.0";
/// Keep-alive cadence the CLOB WS expects (text "PING" -> "PONG").
const PING_EVERY: Duration = Duration::from_secs(10);
/// No frame at all (not even PONG) for this long ends the connection.
const SILENCE_LIMIT: Duration = Duration::from_secs(40);
const MAX_BACKOFF_SECS: u64 = 60;

/// One parsed market-channel event, per asset (token).
#[derive(Debug, Clone, PartialEq)]
pub enum WsEvent {
    Book { asset_id: String, bids: Vec<(Decimal, Decimal)>, asks: Vec<(Decimal, Decimal)> },
    PriceChange { asset_id: String, side: BookSide, price: Decimal, size: Decimal },
    Trade { asset_id: String, price: Decimal, size: Decimal, taker: TakerSide, ts_ms: i64 },
    TickSize { asset_id: String, tick: Decimal },
}

/// What the WS task hands the engine.
#[derive(Debug, Clone, PartialEq)]
pub enum WsIn {
    /// A (re)connection subscribed; books must be rebuilt from new snapshots.
    Connected,
    Disconnected,
    Event { ev: WsEvent, rx_ms: i64 },
}

fn dec(v: &Value) -> Option<Decimal> {
    match v {
        Value::String(s) => Decimal::from_str(s).ok(),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    }
}

fn f64_of(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn levels(v: Option<&Value>) -> Vec<(Decimal, Decimal)> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|l| Some((dec(l.get("price")?)?, dec(l.get("size")?)?)))
                .collect()
        })
        .unwrap_or_default()
}

fn book_side(s: &str) -> Option<BookSide> {
    match s {
        "BUY" | "buy" => Some(BookSide::Bid),
        "SELL" | "sell" => Some(BookSide::Ask),
        _ => None,
    }
}

fn taker_side(s: &str) -> Option<TakerSide> {
    match s {
        "BUY" | "buy" => Some(TakerSide::Buy),
        "SELL" | "sell" => Some(TakerSide::Sell),
        _ => None,
    }
}

fn parse_one(e: &Value, out: &mut Vec<WsEvent>) {
    let Some(kind) = str_of(e, "event_type") else { return };
    match kind {
        "book" => {
            if let Some(asset) = str_of(e, "asset_id") {
                let bids = levels(e.get("bids").or_else(|| e.get("buys")));
                let asks = levels(e.get("asks").or_else(|| e.get("sells")));
                out.push(WsEvent::Book { asset_id: asset.to_string(), bids, asks });
            }
        }
        "price_change" => {
            // Current format: `price_changes: [{asset_id, price, size, side}]`;
            // legacy: top-level `asset_id` + `changes: [{price, size, side}]`.
            let legacy_asset = str_of(e, "asset_id");
            let list = e.get("price_changes").or_else(|| e.get("changes")).and_then(Value::as_array);
            for pc in list.into_iter().flatten() {
                let Some(asset) = str_of(pc, "asset_id").or(legacy_asset) else { continue };
                let (Some(side), Some(price), Some(size)) = (
                    str_of(pc, "side").and_then(book_side),
                    pc.get("price").and_then(dec),
                    pc.get("size").and_then(dec),
                ) else {
                    continue;
                };
                out.push(WsEvent::PriceChange { asset_id: asset.to_string(), side, price, size });
            }
        }
        "last_trade_price" => {
            let (Some(asset), Some(price), Some(size), Some(taker)) = (
                str_of(e, "asset_id"),
                e.get("price").and_then(dec),
                e.get("size").and_then(dec),
                str_of(e, "side").and_then(taker_side),
            ) else {
                return;
            };
            let ts_ms = str_of(e, "timestamp").and_then(|t| t.parse().ok()).unwrap_or(0);
            out.push(WsEvent::Trade { asset_id: asset.to_string(), price, size, taker, ts_ms });
        }
        "tick_size_change" => {
            if let (Some(asset), Some(tick)) = (str_of(e, "asset_id"), e.get("new_tick_size").and_then(dec)) {
                out.push(WsEvent::TickSize { asset_id: asset.to_string(), tick });
            }
        }
        _ => {}
    }
}

/// Parses one WS text frame (an object or an array of objects). Unknown or
/// malformed events are skipped; `"PONG"` yields nothing.
#[must_use]
pub fn parse_ws_text(text: &str) -> Vec<WsEvent> {
    let mut out = Vec::new();
    let Ok(v) = serde_json::from_str::<Value>(text) else { return out };
    match &v {
        Value::Array(items) => items.iter().for_each(|e| parse_one(e, &mut out)),
        Value::Object(_) => parse_one(&v, &mut out),
        _ => {}
    }
    out
}

/// Parses `end_date` as the rewards listing writes it (`2028-11-08 04:59:00+00`)
/// or as RFC3339.
#[must_use]
pub fn parse_end_date(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.with_timezone(&Utc));
    }
    if let Ok(d) = DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%#z") {
        return Some(d.with_timezone(&Utc));
    }
    NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").ok().map(|n| n.and_utc())
}

/// One entry of `/rewards/markets/multi` -> a two-outcome market with an
/// active pool, or `None` (not binary, no pool, malformed).
#[must_use]
pub fn parse_rewards_market(m: &Value) -> Option<PmMarket> {
    let rate: f64 = m.get("rewards_config")?.as_array()?.iter().map(|c| f64_of(c.get("rate_per_day").unwrap_or(&Value::Null))).sum();
    let tokens = m.get("tokens")?.as_array()?;
    if rate <= 0.0 || tokens.len() != 2 {
        return None;
    }
    let tok = |i: usize, k: &str| str_of(&tokens[i], k).map(str::to_string);
    Some(PmMarket {
        condition_id: str_of(m, "condition_id")?.to_string(),
        question: str_of(m, "question").unwrap_or_default().to_string(),
        slug: str_of(m, "market_slug").unwrap_or_default().to_string(),
        yes_token: tok(0, "token_id")?,
        no_token: tok(1, "token_id")?,
        outcomes: [tok(0, "outcome").unwrap_or_else(|| "Yes".into()), tok(1, "outcome").unwrap_or_else(|| "No".into())],
        tick: Decimal::new(1, 2),
        min_order_size: Decimal::from(5),
        rewards: RewardParams {
            rate_per_day: rate,
            min_size: m.get("rewards_min_size").and_then(dec).unwrap_or_default(),
            max_spread_c: m.get("rewards_max_spread").and_then(dec).unwrap_or_default(),
        },
        end_date: str_of(m, "end_date").and_then(parse_end_date),
        price: tokens[0].get("price").map_or(0.0, f64_of),
        volume_24h: m.get("volume_24hr").map_or(0.0, f64_of),
        competitiveness: m.get("market_competitiveness").map_or(0.0, f64_of),
        one_day_change: m.get("one_day_price_change").map_or(0.0, f64_of),
    })
}

/// `/book?token_id=` response.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RestBook {
    pub bids: Vec<(Decimal, Decimal)>,
    pub asks: Vec<(Decimal, Decimal)>,
    pub tick: Option<Decimal>,
    pub min_order_size: Option<Decimal>,
}

#[must_use]
pub fn parse_rest_book(v: &Value) -> RestBook {
    RestBook {
        bids: levels(v.get("bids")),
        asks: levels(v.get("asks")),
        tick: v.get("tick_size").and_then(dec),
        min_order_size: v.get("min_order_size").and_then(dec),
    }
}

/// What `/v2/resolutions` says about one condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Resolved: USD one YES share (outcome 0) pays; a NO share pays the rest of 1. `tokens` are the market's two
    /// token ids in outcome order (empty until [`parse_market_tokens`] gave them): a position is booked only if they
    /// match the stored YES and NO tokens.
    Resolved { yes_pays: Decimal, disputed: bool, tokens: Vec<String> },
    /// No row yet, or a lifecycle state before `resolved` (a running dispute too).
    Pending(String),
    /// An answer that cannot be read as a result. The result is never guessed.
    Unclear(String),
}

#[must_use]
pub fn parse_resolution(v: &Value, condition_id: &str) -> Resolution {
    let Some(data) = v.get("data").and_then(Value::as_array) else { return Resolution::Unclear("no data array".into()) };
    let mut pays: Option<Decimal> = None;
    let mut disputed = false;
    let of_condition = |r: &&Value| str_of(r, "condition_id").is_some_and(|c| c.eq_ignore_ascii_case(condition_id));
    for row in data.iter().filter(of_condition) {
        match str_of(row, "status") {
            Some("resolved") => {}
            Some(s) => return Resolution::Pending(format!("status {s}")),
            None => return Resolution::Unclear("row without a status".into()),
        }
        let value = match row_yes_pays(row) {
            Ok(x) => x,
            Err(e) => return Resolution::Unclear(e),
        };
        if pays.is_some_and(|p| p != value) {
            return Resolution::Unclear("rows disagree".into());
        }
        pays = Some(value);
        disputed |= row.get("was_disputed").and_then(Value::as_bool).unwrap_or(false);
    }
    match pays {
        Some(yes_pays) => Resolution::Resolved { yes_pays, disputed, tokens: Vec::new() },
        None => Resolution::Pending("no resolution row".into()),
    }
}

/// What a YES share pays by one `resolved` row. Newer rows carry `payouts` (micro-USDC per share of outcome 0 and 1),
/// older UMA rows only `price` on UMA's 1e18 scale (1 = outcome 0, 0 = outcome 1).
fn row_yes_pays(row: &Value) -> Result<Decimal, String> {
    const SHARE: i64 = 1_000_000;
    if let Some(p) = row.get("payouts").filter(|p| !p.is_null()) {
        let pair: Option<Vec<i64>> = p.as_array().and_then(|a| a.iter().map(Value::as_i64).collect());
        return match pair.as_deref() {
            Some(&[yes, no]) if yes >= 0 && no >= 0 && yes.checked_add(no) == Some(SHARE) => {
                Ok((Decimal::from(yes) / Decimal::from(SHARE)).normalize())
            }
            _ => Err(format!("payouts {p}")),
        };
    }
    match str_of(row, "price") {
        Some("1000000000000000000") => Ok(Decimal::ONE),
        Some("0") => Ok(Decimal::ZERO),
        other => Err(format!("price {}", other.unwrap_or("missing"))),
    }
}

/// The two token ids of one market of a Gamma `/markets` answer, in outcome order.
#[must_use]
pub fn parse_market_tokens(v: &Value, condition_id: &str) -> Option<Vec<String>> {
    let m = v.as_array()?.iter().find(|m| str_of(m, "conditionId").is_some_and(|c| c.eq_ignore_ascii_case(condition_id)))?;
    // A JSON array inside a string.
    let ids: Vec<String> = serde_json::from_str(str_of(m, "clobTokenIds")?).ok()?;
    (ids.len() == 2).then_some(ids)
}

/// A client whose every request is answered with one canned response.
#[cfg(test)]
pub(super) async fn canned_client(status: &'static str, resolutions: &'static str, markets: &'static str) -> RestClient {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let body = if String::from_utf8_lossy(&buf[..n]).starts_with("GET /markets?") { markets } else { resolutions };
            let len = body.len();
            let resp = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {len}\r\nconnection: close\r\n\r\n{body}");
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });
    let mut rest = RestClient::new().expect("client");
    rest.data_api = format!("http://{addr}");
    rest.gamma_api = format!("http://{addr}");
    rest
}

/// Public REST client (GET only).
#[derive(Clone)]
pub struct RestClient {
    http: reqwest::Client,
    base: String,
    data_api: String,
    gamma_api: String,
}

impl RestClient {
    /// # Errors
    /// If the HTTP client cannot be built.
    pub fn new() -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("http client: {e}"))?;
        Ok(Self { http, base: CLOB.to_string(), data_api: DATA_API.to_string(), gamma_api: GAMMA_API.to_string() })
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        self.get_from(&self.base, path).await
    }

    async fn get_from(&self, base: &str, path: &str) -> Result<Value, String> {
        let url = format!("{base}{path}");
        let resp = self.http.get(&url).send().await.map_err(|e| format!("GET {path}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("GET {path}: HTTP {}", resp.status()));
        }
        resp.json().await.map_err(|e| format!("GET {path}: body: {e}"))
    }

    /// Every two-outcome market with an active rewards pool (paged, at most
    /// `max_pages` pages of 500).
    ///
    /// # Errors
    /// On the first failed page (a partial list would bias the selector).
    pub async fn rewarded_markets(&self, max_pages: usize) -> Result<Vec<PmMarket>, String> {
        let mut out = Vec::new();
        let mut cursor = String::new();
        for _ in 0..max_pages {
            let mut path = "/rewards/markets/multi?page_size=500".to_string();
            if !cursor.is_empty() {
                path.push_str("&next_cursor=");
                path.push_str(&cursor);
            }
            let page = self.get(&path).await?;
            let data = page.get("data").and_then(Value::as_array);
            let n = data.map_or(0, Vec::len);
            out.extend(data.into_iter().flatten().filter_map(parse_rewards_market));
            cursor = str_of(&page, "next_cursor").unwrap_or_default().to_string();
            if n == 0 || cursor.is_empty() || cursor == "LTE=" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(out)
    }

    /// PM-07: the resolution rows of up to [`MAX_RESOLUTION_IDS`] conditions (read with [`parse_resolution`]).
    ///
    /// # Errors
    /// On HTTP (a 429 too) or decode failure.
    pub async fn resolutions(&self, condition_ids: &[String]) -> Result<Value, String> {
        self.get_from(&self.data_api, &format!("/v2/resolutions?condition={}", condition_ids.join(","))).await
    }

    /// PM-07: the Gamma rows of up to [`MAX_RESOLUTION_IDS`] closed markets (read with [`parse_market_tokens`]).
    ///
    /// # Errors
    /// On HTTP or decode failure.
    pub async fn closed_markets(&self, condition_ids: &[String]) -> Result<Value, String> {
        let ids = condition_ids.join("&condition_ids=");
        self.get_from(&self.gamma_api, &format!("/markets?closed=true&limit={MAX_RESOLUTION_IDS}&condition_ids={ids}")).await
    }

    /// # Errors
    /// On HTTP or decode failure.
    pub async fn book(&self, token: &str) -> Result<RestBook, String> {
        Ok(parse_rest_book(&self.get(&format!("/book?token_id={token}")).await?))
    }
}

/// Runs the market WS until `tx` is closed. Subscribes to the asset ids on
/// `assets`; a change of the set reconnects with the new set. Reconnects with
/// exponential backoff (1 s .. 60 s) on any error or on silence.
pub async fn run_ws(mut assets: watch::Receiver<Vec<String>>, tx: mpsc::Sender<WsIn>) {
    let mut attempt: u32 = 0;
    loop {
        let set = assets.borrow_and_update().clone();
        if set.is_empty() {
            if assets.changed().await.is_err() {
                return;
            }
            continue;
        }
        let result = run_once(&set, &mut assets, &tx).await;
        if tx.send(WsIn::Disconnected).await.is_err() {
            return;
        }
        match result {
            Ok(()) => attempt = 0,
            Err(err) => {
                attempt = attempt.saturating_add(1);
                warn!(attempt, error = %err, "polymarket ws error, reconnecting");
                let secs = 2u64.saturating_pow(attempt.min(7) - 1).min(MAX_BACKOFF_SECS);
                tokio::time::sleep(Duration::from_secs(secs)).await;
            }
        }
    }
}

async fn run_once(set: &[String], assets: &mut watch::Receiver<Vec<String>>, tx: &mpsc::Sender<WsIn>) -> Result<(), String> {
    let (ws, _) = tokio_tungstenite::connect_async(WS_URL).await.map_err(|e| format!("connect: {e}"))?;
    let (mut write, mut read) = ws.split();
    let sub = serde_json::json!({ "assets_ids": set, "type": "market" }).to_string();
    write.send(Message::Text(sub.into())).await.map_err(|e| format!("subscribe: {e}"))?;
    info!(assets = set.len(), "polymarket ws subscribed");
    tx.send(WsIn::Connected).await.map_err(|_| "engine gone".to_string())?;
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut last_rx = tokio::time::Instant::now();
    loop {
        tokio::select! {
            msg = read.next() => {
                let Some(msg) = msg else { return Err("stream ended".into()) };
                last_rx = tokio::time::Instant::now();
                match msg.map_err(|e| format!("read: {e}"))? {
                    Message::Text(text) => {
                        let rx_ms = Utc::now().timestamp_millis();
                        for ev in parse_ws_text(text.as_str()) {
                            tx.send(WsIn::Event { ev, rx_ms }).await.map_err(|_| "engine gone".to_string())?;
                        }
                    }
                    Message::Close(frame) => return Err(format!("closed: {frame:?}")),
                    _ => {}
                }
            }
            _ = ping.tick() => {
                if last_rx.elapsed() > SILENCE_LIMIT {
                    return Err("silent connection".into());
                }
                write.send(Message::Text("PING".into())).await.map_err(|e| format!("ping: {e}"))?;
            }
            changed = assets.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                info!("polymarket market set changed, resubscribing");
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Datelike, Timelike};
    use rust_decimal_macros::dec;

    use super::*;

    // Frames as recorded by research/s4_polymarket/recorder.py (shortened ids).
    const PRICE_CHANGE: &str = r#"{"market":"0x9c08","price_changes":[{"asset_id":"Y","price":"0.14","size":"58750.15","side":"BUY","hash":"f8","best_bid":"0.15","best_ask":"0.16"},{"asset_id":"N","price":"0.86","size":"58750.15","side":"SELL","hash":"f8b","best_bid":"0.84","best_ask":"0.85"}],"timestamp":"1796497650036","event_type":"price_change"}"#;
    const TRADE: &str = r#"{"market":"0x602b","asset_id":"N","price":"0.839","size":"94.79","fee_rate_bps":"0","side":"BUY","timestamp":"1796497725103","event_type":"last_trade_price","transaction_hash":"0x2ae8"}"#;
    const BOOKS: &str = r#"[{"market":"0xb7","asset_id":"Y","timestamp":"1796497648232","hash":"f9","bids":[{"price":"0.01","size":"4271.43"},{"price":"0.16","size":"32"}],"asks":[{"price":"0.18","size":"100"}],"event_type":"book"},{"event_type":"tick_size_change","asset_id":"Y","old_tick_size":"0.01","new_tick_size":"0.001"}]"#;

    #[test]
    fn price_change_yields_both_mirrored_legs() {
        let evs = parse_ws_text(PRICE_CHANGE);
        assert_eq!(
            evs,
            vec![
                WsEvent::PriceChange { asset_id: "Y".into(), side: BookSide::Bid, price: dec!(0.14), size: dec!(58750.15) },
                WsEvent::PriceChange { asset_id: "N".into(), side: BookSide::Ask, price: dec!(0.86), size: dec!(58750.15) },
            ]
        );
    }

    #[test]
    fn trade_and_array_frames_parse() {
        assert_eq!(
            parse_ws_text(TRADE),
            vec![WsEvent::Trade { asset_id: "N".into(), price: dec!(0.839), size: dec!(94.79), taker: TakerSide::Buy, ts_ms: 1_796_497_725_103 }]
        );
        let evs = parse_ws_text(BOOKS);
        assert_eq!(evs.len(), 2);
        assert_eq!(
            evs[0],
            WsEvent::Book {
                asset_id: "Y".into(),
                bids: vec![(dec!(0.01), dec!(4271.43)), (dec!(0.16), dec!(32))],
                asks: vec![(dec!(0.18), dec!(100))],
            }
        );
        assert_eq!(evs[1], WsEvent::TickSize { asset_id: "Y".into(), tick: dec!(0.001) });
    }

    #[test]
    fn junk_frames_are_ignored() {
        assert!(parse_ws_text("PONG").is_empty());
        assert!(parse_ws_text(r#"{"event_type":"last_trade_price","asset_id":"Y"}"#).is_empty());
        assert!(parse_ws_text(r#"{"event_type":"new_thing"}"#).is_empty());
    }

    #[test]
    fn rewards_listing_entry_parses() {
        let m: Value = serde_json::from_str(
            r#"{"condition_id":"0x60","market_slug":"jensen","question":"Jensen out?","rewards_config":[{"rate_per_day":600},{"rate_per_day":"400"}],
            "rewards_max_spread":4.5,"rewards_min_size":200,"tokens":[{"token_id":"Y","outcome":"Yes","price":0.163},{"token_id":"N","outcome":"No","price":0.837}],
            "volume_24hr":278413.3,"market_competitiveness":11.09,"one_day_price_change":-0.01,"end_date":"2026-12-31 12:00:00+00"}"#,
        )
        .expect("json");
        let p = parse_rewards_market(&m).expect("market");
        assert!((p.rewards.rate_per_day - 1000.0).abs() < 1e-9);
        assert_eq!(p.rewards.max_spread_c, dec!(4.5));
        assert_eq!(p.rewards.min_size, dec!(200));
        assert_eq!((p.yes_token.as_str(), p.no_token.as_str()), ("Y", "N"));
        let end = p.end_date.expect("end");
        assert_eq!((end.year(), end.month(), end.day(), end.hour()), (2026, 12, 31, 12));
    }

    #[test]
    fn markets_without_a_pool_or_not_binary_are_dropped() {
        let no_pool: Value = serde_json::from_str(r#"{"condition_id":"x","rewards_config":[],"tokens":[{"token_id":"a"},{"token_id":"b"}]}"#).expect("json");
        assert!(parse_rewards_market(&no_pool).is_none());
        let three: Value =
            serde_json::from_str(r#"{"condition_id":"x","rewards_config":[{"rate_per_day":5}],"tokens":[{"token_id":"a"},{"token_id":"b"},{"token_id":"c"}]}"#)
                .expect("json");
        assert!(parse_rewards_market(&three).is_none());
    }

    #[test]
    fn rest_book_parses_tick_and_min_size() {
        let v: Value = serde_json::from_str(r#"{"bids":[{"price":"0.15","size":"10"}],"asks":[],"tick_size":"0.001","min_order_size":"5"}"#).expect("json");
        let b = parse_rest_book(&v);
        assert_eq!(b.tick, Some(dec!(0.001)));
        assert_eq!(b.min_order_size, Some(dec!(5)));
        assert_eq!(b.bids, vec![(dec!(0.15), dec!(10))]);
    }

    // PM-07. Rows recorded from data-api.polymarket.com/v2/resolutions on 2026-12-26 (hashes shortened): older UMA
    // rows carry only `price` (1e18 scale), newer ones `payouts` (micro-USDC per share, [outcome0, outcome1]).
    const RES_PRICE_NO: &str = r#"{"data":[{"question_id":"0xd9","condition_id":"0x1b67","status":"resolved","extended_review":false,"was_disputed":false,"new_version_q":true,"proposed_price":"0","reproposed_price":"69","price":"0","transaction_hash":"0x0f","log_index":"341","last_update_timestamp":"1798268468"}]}"#;
    const RES_PRICE_YES: &str = r#"{"data":[{"question_id":"0x23","condition_id":"0x8207","status":"resolved","extended_review":false,"was_disputed":false,"new_version_q":true,"proposed_price":"1000000000000000000","reproposed_price":"69","price":"1000000000000000000","transaction_hash":"0x71","log_index":"506","last_update_timestamp":"1798268468"}]}"#;
    const RES_PAYOUTS_NO: &str = r#"{"data":[{"question_id":"0x15","condition_id":"0x0237","status":"resolved","extended_review":false,"was_disputed":false,"new_version_q":false,"market_type":"INCREMENTAL_NEGRISK","payouts":[0,1000000],"reporter":"UMA_OO","resolved_at":"2026-12-26T06:57:14Z","uma":{"state":"settled","settled_price":"0","dispute_count":0}}]}"#;

    fn res(body: &str, cond: &str) -> Resolution {
        parse_resolution(&serde_json::from_str(body).expect("json"), cond)
    }

    fn resolved(yes_pays: Decimal) -> Resolution {
        Resolution::Resolved { yes_pays, disputed: false, tokens: Vec::new() }
    }

    #[test]
    fn recorded_resolutions_give_what_a_yes_share_pays() {
        assert_eq!(res(RES_PRICE_NO, "0x1b67"), resolved(dec!(0)));
        assert_eq!(res(RES_PRICE_YES, "0x8207"), resolved(dec!(1)));
        assert_eq!(res(RES_PAYOUTS_NO, "0x0237"), resolved(dec!(0)));
        let yes = r#"{"data":[{"condition_id":"0xAB","status":"resolved","was_disputed":true,"payouts":[1000000,0]}]}"#;
        assert_eq!(res(yes, "0xab"), Resolution::Resolved { yes_pays: dec!(1), disputed: true, tokens: Vec::new() });
        // An official split (the venue's 50/50 outcome) is a result too.
        let split = r#"{"data":[{"condition_id":"c","status":"resolved","payouts":[500000,500000]}]}"#;
        assert_eq!(res(split, "c"), resolved(dec!(0.5)));
        // A batched answer: only the rows of the asked condition count.
        let both = r#"{"data":[{"condition_id":"a","status":"resolved","payouts":[1000000,0]},{"condition_id":"b","status":"proposed"}]}"#;
        assert_eq!(res(both, "a"), resolved(dec!(1)));
        assert_eq!(res(both, "b"), Resolution::Pending("status proposed".into()));
    }

    #[test]
    fn a_market_that_is_not_resolved_yet_is_pending() {
        assert_eq!(res(r#"{"data":[]}"#, "c"), Resolution::Pending("no resolution row".into()));
        for status in ["initialized", "posed", "proposed", "challenged", "reproposed", "disputed", "active", "arbitration"] {
            // A proposed or disputed price is not a result.
            let body = format!(r#"{{"data":[{{"condition_id":"c","status":"{status}","price":"0","proposed_price":"0","payouts":null}}]}}"#);
            assert_eq!(res(&body, "c"), Resolution::Pending(format!("status {status}")), "{status}");
        }
        // One row resolved and another one still open: not final.
        let mixed = r#"{"data":[{"condition_id":"c","status":"resolved","price":"0"},{"condition_id":"c","status":"disputed"}]}"#;
        assert_eq!(res(mixed, "c"), Resolution::Pending("status disputed".into()));
    }

    #[test]
    fn an_unreadable_resolution_is_unclear_never_guessed() {
        let unclear = |body: &str| matches!(res(body, "c"), Resolution::Unclear(_));
        assert!(unclear(r#"{"error":"nope"}"#));
        assert!(unclear(r#"{"data":{}}"#));
        assert!(unclear("[]"));
        for row in [
            r#""price":"0""#,
            r#""status":"resolved""#,
            r#""status":"resolved","price":null"#,
            r#""status":"resolved","price":"69""#,
            r#""status":"resolved","price":"500000000000000000""#,
            r#""status":"resolved","price":"1""#,
            r#""status":"resolved","payouts":[]"#,
            r#""status":"resolved","payouts":[1000000]"#,
            r#""status":"resolved","payouts":[1000000,1000000]"#,
            r#""status":"resolved","payouts":[0,0]"#,
            r#""status":"resolved","payouts":[2000000,-1000000]"#,
            r#""status":"resolved","payouts":["1000000","0"]"#,
            // Unreadable payouts are not replaced by the price.
            r#""status":"resolved","payouts":"x","price":"0""#,
        ] {
            assert!(unclear(&format!(r#"{{"data":[{{"condition_id":"c",{row}}}]}}"#)), "{row}");
        }
        // Two rows that disagree.
        assert!(unclear(r#"{"data":[{"condition_id":"c","status":"resolved","price":"0"},{"condition_id":"c","status":"resolved","payouts":[1000000,0]}]}"#));
    }

    #[test]
    fn market_tokens_are_read_in_outcome_order() {
        // As gamma-api.polymarket.com/markets writes them (ids shortened).
        let v: Value = serde_json::from_str(r#"[{"conditionId":"0x1B67","closed":true,"clobTokenIds":"[\"8956\", \"9267\"]"},{"conditionId":"0x99","clobTokenIds":"[\"1\"]"}]"#).expect("json");
        assert_eq!(parse_market_tokens(&v, "0x1b67"), Some(vec!["8956".to_string(), "9267".to_string()]));
        assert_eq!(parse_market_tokens(&v, "0x99"), None);
        assert_eq!(parse_market_tokens(&v, "0x00"), None);
    }

    #[tokio::test]
    async fn a_refused_resolution_request_is_an_error() {
        let ids = vec!["c".to_string()];
        let err = canned_client("429 Too Many Requests", "{}", "[]").await.resolutions(&ids).await.expect_err("429");
        assert!(err.contains("429"), "{err}");
        assert!(canned_client("200 OK", "<html>", "[]").await.resolutions(&ids).await.is_err());
        let ok = canned_client("200 OK", r#"{"data":[]}"#, "[]").await.resolutions(&ids).await.expect("200");
        assert_eq!(ok, serde_json::json!({ "data": [] }));
    }

    #[test]
    fn end_dates_parse_in_both_formats() {
        assert!(parse_end_date("2028-11-08 04:59:00+00").is_some());
        assert!(parse_end_date("2026-12-31T12:00:00Z").is_some());
        assert!(parse_end_date("soon").is_none());
    }
}
