//! Public REST adapters of the S6 screener: Gate.io, MEXC, Binance spot.
//! GET requests on public market-data endpoints only (no keys, no signing,
//! no account or order endpoints). Parsing is pure and fixture-tested; the
//! [`VenueClient`] only adds HTTP.

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::metrics::{BookSnap, Trade};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Venue {
    Gate,
    Mexc,
    Binance,
}

impl Venue {
    pub const ALL: [Venue; 3] = [Venue::Gate, Venue::Mexc, Venue::Binance];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Venue::Gate => "gate",
            Venue::Mexc => "mexc",
            Venue::Binance => "binance",
        }
    }

    #[must_use]
    pub fn base_url(self) -> &'static str {
        match self {
            Venue::Gate => "https://api.gateio.ws/api/v4",
            Venue::Mexc => "https://api.mexc.com/api/v3",
            Venue::Binance => "https://api.binance.com/api/v3",
        }
    }

    /// Venue-native pair name: `MEME_USDT` on Gate, `MEMEUSDT` elsewhere.
    #[must_use]
    pub fn native(self, base: &str, quote: &str) -> String {
        match self {
            Venue::Gate => format!("{base}_{quote}"),
            Venue::Mexc | Venue::Binance => format!("{base}{quote}"),
        }
    }

    /// Trades returned per request (all three cap at 1000).
    #[must_use]
    pub fn trade_limit(self) -> usize {
        1000
    }
}

impl fmt::Display for Venue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One spot pair with its 24 h stats (symbols list joined with the tickers).
#[derive(Debug, Clone, PartialEq)]
pub struct CoinInfo {
    pub base: String,
    pub quote: String,
    pub tradable: bool,
    /// Listing time when the symbols endpoint carries it (Gate `buy_start`).
    pub listed_at_ms: Option<i64>,
    /// Maker fee the venue publishes for this pair, bps.
    pub maker_fee_bps: Option<f64>,
    pub last: f64,
    pub vol_24h_usd: f64,
    pub change_24h_pct: f64,
}

impl CoinInfo {
    /// Display symbol, `BASE/QUOTE`.
    #[must_use]
    pub fn symbol(&self) -> String {
        format!("{}/{}", self.base, self.quote)
    }
}

/// A parsed print with the venue's id when it has one (MEXC does not).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawTrade {
    pub id: Option<i64>,
    pub trade: Trade,
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn int(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => s.parse::<i64>().ok().or_else(|| s.parse::<f64>().ok().map(|f| f as i64)),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        _ => None,
    }
}

fn levels(v: &Value) -> Vec<(f64, f64)> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| Some((num(l.get(0)?)?, num(l.get(1)?)?)))
                .filter(|(p, q)| *p > 0.0 && *q > 0.0)
                .collect()
        })
        .unwrap_or_default()
}

/// Book from a depth response. `ts_ms` = the venue's response time when it
/// carries one (Gate `current`, MEXC `timestamp`), else `None`.
pub fn parse_book(venue: Venue, v: &Value) -> Result<(BookSnap, Option<i64>), String> {
    let (bids, asks) = (levels(&v["bids"]), levels(&v["asks"]));
    if v.get("bids").is_none() || v.get("asks").is_none() {
        return Err(format!("{venue}: depth without bids/asks: {}", truncate(v)));
    }
    let ts = match venue {
        Venue::Gate => v.get("current").and_then(int),
        Venue::Mexc => v.get("timestamp").and_then(int),
        Venue::Binance => None,
    };
    Ok((BookSnap { ts_ms: ts.unwrap_or(0), bids, asks }, ts))
}

/// Trades from a recent-trades response (any order; the caller sorts).
pub fn parse_trades(venue: Venue, v: &Value) -> Result<Vec<RawTrade>, String> {
    let arr = v.as_array().ok_or_else(|| format!("{venue}: trades not a list: {}", truncate(v)))?;
    let out = arr
        .iter()
        .filter_map(|t| {
            let (id, ts, px, qty, taker_buy) = match venue {
                // side = taker side
                Venue::Gate => (
                    t.get("id").and_then(int),
                    int(t.get("create_time_ms")?)?,
                    num(t.get("price")?)?,
                    num(t.get("amount")?)?,
                    t.get("side")?.as_str()? == "buy",
                ),
                // isBuyerMaker = the seller was the taker
                Venue::Mexc => (
                    None,
                    int(t.get("time")?)?,
                    num(t.get("price")?)?,
                    num(t.get("qty")?)?,
                    !t.get("isBuyerMaker")?.as_bool()?,
                ),
                // aggTrades: m = buyer is maker
                Venue::Binance => (
                    t.get("a").and_then(int),
                    int(t.get("T")?)?,
                    num(t.get("p")?)?,
                    num(t.get("q")?)?,
                    !t.get("m")?.as_bool()?,
                ),
            };
            (px > 0.0 && qty > 0.0).then_some(RawTrade { id, trade: Trade { ts_ms: ts, px, qty, taker_buy } })
        })
        .collect();
    Ok(out)
}

/// Server time, ms.
pub fn parse_time(venue: Venue, v: &Value) -> Result<i64, String> {
    let key = match venue {
        Venue::Gate => "server_time",
        Venue::Mexc | Venue::Binance => "serverTime",
    };
    v.get(key).and_then(int).ok_or_else(|| format!("{venue}: no {key}: {}", truncate(v)))
}

/// Open time of the first daily candle, ms (`None` if no candle).
pub fn parse_first_kline(v: &Value) -> Option<i64> {
    v.as_array()?.iter().filter_map(|k| k.get(0).and_then(int)).min()
}

/// Joins the symbols list with the 24 h tickers.
#[allow(clippy::too_many_lines)]
pub fn parse_universe(venue: Venue, symbols: &Value, tickers: &Value) -> Result<Vec<CoinInfo>, String> {
    use std::collections::HashMap;
    let tick_arr = tickers.as_array().ok_or_else(|| format!("{venue}: tickers not a list"))?;
    let mut tick: HashMap<String, (f64, f64, f64)> = HashMap::new();
    for t in tick_arr {
        let (sym, last, vol, chg) = match venue {
            Venue::Gate => (
                t.get("currency_pair").and_then(Value::as_str),
                t.get("last").and_then(num),
                t.get("quote_volume").and_then(num),
                t.get("change_percentage").and_then(num),
            ),
            // MEXC priceChangePercent is a fraction (0.001 = 0.1 %), Binance's is in percent.
            Venue::Mexc => (
                t.get("symbol").and_then(Value::as_str),
                t.get("lastPrice").and_then(num),
                t.get("quoteVolume").and_then(num),
                t.get("priceChangePercent").and_then(num).map(|f| f * 100.0),
            ),
            Venue::Binance => (
                t.get("symbol").and_then(Value::as_str),
                t.get("lastPrice").and_then(num),
                t.get("quoteVolume").and_then(num),
                t.get("priceChangePercent").and_then(num),
            ),
        };
        if let Some(s) = sym {
            tick.insert(s.to_string(), (last.unwrap_or(0.0), vol.unwrap_or(0.0), chg.unwrap_or(0.0)));
        }
    }
    let list = match venue {
        Venue::Gate => symbols.as_array(),
        Venue::Mexc | Venue::Binance => symbols.get("symbols").and_then(Value::as_array),
    }
    .ok_or_else(|| format!("{venue}: symbols not a list"))?;
    let mut out = Vec::with_capacity(list.len());
    for s in list {
        let parsed = match venue {
            Venue::Gate => (|| {
                let buy_start = s.get("buy_start").and_then(int).filter(|t| *t > 0);
                Some((
                    s.get("id")?.as_str()?.to_string(),
                    s.get("base")?.as_str()?.to_string(),
                    s.get("quote")?.as_str()?.to_string(),
                    s.get("trade_status")?.as_str()? == "tradable",
                    buy_start.map(|t| t * 1000),
                    // `fee` is a percent: "0.2" = 20 bps
                    s.get("fee").and_then(num).map(|f| f * 100.0),
                ))
            })(),
            Venue::Mexc => (|| {
                Some((
                    s.get("symbol")?.as_str()?.to_string(),
                    s.get("baseAsset")?.as_str()?.to_string(),
                    s.get("quoteAsset")?.as_str()?.to_string(),
                    s.get("status")?.as_str()? == "1" && s.get("isSpotTradingAllowed").and_then(Value::as_bool).unwrap_or(false),
                    None,
                    // a fraction: "0" = 0 bps, "0.001" = 10 bps
                    s.get("makerCommission").and_then(num).map(|f| f * 1e4),
                ))
            })(),
            Venue::Binance => (|| {
                Some((
                    s.get("symbol")?.as_str()?.to_string(),
                    s.get("baseAsset")?.as_str()?.to_string(),
                    s.get("quoteAsset")?.as_str()?.to_string(),
                    s.get("status")?.as_str()? == "TRADING" && s.get("isSpotTradingAllowed").and_then(Value::as_bool).unwrap_or(true),
                    None,
                    None,
                ))
            })(),
        };
        let Some((native, base, quote, tradable, listed_at_ms, maker_fee_bps)) = parsed else { continue };
        let (last, vol_24h_usd, change_24h_pct) = tick.get(&native).copied().unwrap_or((0.0, 0.0, 0.0));
        out.push(CoinInfo { base, quote, tradable, listed_at_ms, maker_fee_bps, last, vol_24h_usd, change_24h_pct });
    }
    Ok(out)
}

const STABLES: &[&str] = &[
    "USDT", "USDC", "FDUSD", "TUSD", "DAI", "USDE", "USDP", "BUSD", "PYUSD", "USD1", "USDD", "USDS", "RLUSD", "FRAX",
    "GUSD", "LUSD", "SUSD", "EURC", "EURI", "AEUR", "EUR", "USDQ", "USDT0", "BFUSD", "USDX", "USDJ", "XUSD", "USDB",
    "USTC", "UST", "CUSD", "SUSDE", "USR", "USDF", "FDUSD1", "EURT", "GBP", "TRY", "BRL",
];

/// Leveraged / ETF tokens: `BTC3L`, `ETH5S`, legacy `BNBUP` / `BNBDOWN`, `BEAR` / `BULL`.
#[must_use]
pub fn is_leveraged(base: &str) -> bool {
    let b = base.as_bytes();
    let n = b.len();
    let lev = n > 2 && (b[n - 1] == b'L' || b[n - 1] == b'S') && b[n - 2].is_ascii_digit();
    lev || (n > 4 && (base.ends_with("UP") || base.ends_with("DOWN")) && base.len() > 4 && base.starts_with(char::is_alphabetic)
        && ["BTCUP", "BTCDOWN", "ETHUP", "ETHDOWN", "BNBUP", "BNBDOWN", "XRPUP", "XRPDOWN", "ADAUP", "ADADOWN"].contains(&base))
        || base.ends_with("BEAR")
        || base.ends_with("BULL")
}

/// Universe filter: tradable USDT pairs, no stablecoins or leveraged tokens, 24 h volume >= the floor.
#[must_use]
pub fn eligible(c: &CoinInfo, min_vol_24h_usd: f64) -> bool {
    c.quote == "USDT"
        && c.tradable
        && c.last > 0.0
        && c.vol_24h_usd >= min_vol_24h_usd
        && !STABLES.contains(&c.base.as_str())
        && !is_leveraged(&c.base)
}

/// Dedupe cursor for polled trades: by id where the venue has one, else by
/// `(time, price, qty, side)` at the last seen millisecond.
#[derive(Debug, Clone, Default)]
pub struct TradeCursor {
    last_id: Option<i64>,
    last_ms: Option<i64>,
    keys_at_last_ms: HashSet<(u64, u64, bool)>,
}

impl TradeCursor {
    #[must_use]
    pub fn last_id(&self) -> Option<i64> {
        self.last_id
    }

    /// Returns the new trades sorted by time and whether some may have been
    /// lost (a gap in the ids, or a full page that does not reach back to the
    /// previous poll).
    pub fn take_new(&mut self, mut raw: Vec<RawTrade>, page_limit: usize) -> (Vec<Trade>, bool) {
        let full = raw.len() >= page_limit;
        let with_ids = !raw.is_empty() && raw.iter().all(|r| r.id.is_some());
        if with_ids {
            raw.sort_by_key(|r| r.id);
            let prev = self.last_id;
            let fresh: Vec<RawTrade> = raw.into_iter().filter(|r| prev.is_none_or(|p| r.id.unwrap_or(0) > p)).collect();
            let lost = match (prev, fresh.first().and_then(|r| r.id)) {
                (Some(p), Some(first)) => first > p + 1,
                _ => false,
            };
            if let Some(last) = fresh.last().and_then(|r| r.id) {
                self.last_id = Some(last);
            }
            let mut out: Vec<Trade> = fresh.into_iter().map(|r| r.trade).collect();
            out.sort_by_key(|t| t.ts_ms);
            return (out, lost);
        }
        raw.sort_by_key(|r| r.trade.ts_ms);
        let key = |t: &Trade| (t.px.to_bits(), t.qty.to_bits(), t.taker_buy);
        let oldest = raw.first().map(|r| r.trade.ts_ms);
        let mut out = Vec::new();
        for r in raw {
            let t = r.trade;
            let new = match self.last_ms {
                None => true,
                Some(l) if t.ts_ms > l => true,
                Some(l) if t.ts_ms == l => !self.keys_at_last_ms.contains(&key(&t)),
                Some(_) => false,
            };
            if new {
                out.push(t);
            }
        }
        let lost = full && matches!((self.last_ms, oldest), (Some(l), Some(o)) if o > l);
        if let Some(max) = out.iter().map(|t| t.ts_ms).max() {
            if self.last_ms != Some(max) {
                self.keys_at_last_ms.clear();
            }
            self.last_ms = Some(max);
            for t in out.iter().filter(|t| t.ts_ms == max) {
                self.keys_at_last_ms.insert(key(t));
            }
        }
        (out, lost)
    }
}

fn truncate(v: &Value) -> String {
    let s = v.to_string();
    s.chars().take(200).collect()
}

/// HTTP error worth backing off for (rate limit / ban / server trouble).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    pub status: Option<u16>,
    pub msg: String,
}

impl HttpError {
    /// 418 / 429 (rate limit), 403 (WAF): back the whole venue off.
    #[must_use]
    pub fn is_rate_limit(&self) -> bool {
        matches!(self.status, Some(403 | 418 | 429))
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            Some(s) => write!(f, "HTTP {s}: {}", self.msg),
            None => f.write_str(&self.msg),
        }
    }
}

/// Public REST client for one venue.
#[derive(Clone)]
pub struct VenueClient {
    pub venue: Venue,
    http: reqwest::Client,
}

impl VenueClient {
    pub fn new(venue: Venue) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent("mm-screener/0.1 (public market data)")
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { venue, http })
    }

    async fn get(&self, path: &str) -> Result<Value, HttpError> {
        let url = format!("{}{path}", self.venue.base_url());
        let resp = self.http.get(&url).send().await.map_err(|e| HttpError { status: None, msg: e.to_string() })?;
        let status = resp.status();
        if !status.is_success() {
            let body: String = resp.text().await.unwrap_or_default().chars().take(200).collect();
            return Err(HttpError { status: Some(status.as_u16()), msg: body });
        }
        resp.json::<Value>().await.map_err(|e| HttpError { status: None, msg: e.to_string() })
    }

    fn parse<T>(r: Result<T, String>) -> Result<T, HttpError> {
        r.map_err(|msg| HttpError { status: None, msg })
    }

    pub async fn universe(&self) -> Result<Vec<CoinInfo>, HttpError> {
        let (sym_path, tick_path) = match self.venue {
            Venue::Gate => ("/spot/currency_pairs", "/spot/tickers"),
            Venue::Mexc => ("/exchangeInfo", "/ticker/24hr"),
            Venue::Binance => ("/exchangeInfo?permissions=SPOT", "/ticker/24hr"),
        };
        let symbols = self.get(sym_path).await?;
        let tickers = self.get(tick_path).await?;
        Self::parse(parse_universe(self.venue, &symbols, &tickers))
    }

    /// Top 50 levels; the second value is the venue's response time, if any.
    pub async fn book(&self, native: &str) -> Result<(BookSnap, Option<i64>), HttpError> {
        let path = match self.venue {
            Venue::Gate => format!("/spot/order_book?currency_pair={native}&limit=50"),
            Venue::Mexc | Venue::Binance => format!("/depth?symbol={native}&limit=50"),
        };
        let v = self.get(&path).await?;
        Self::parse(parse_book(self.venue, &v))
    }

    /// Recent trades; Binance continues gaplessly from `from_id`.
    pub async fn trades(&self, native: &str, from_id: Option<i64>) -> Result<Vec<RawTrade>, HttpError> {
        let lim = self.venue.trade_limit();
        let path = match (self.venue, from_id) {
            (Venue::Gate, _) => format!("/spot/trades?currency_pair={native}&limit={lim}"),
            (Venue::Mexc, _) => format!("/trades?symbol={native}&limit={lim}"),
            (Venue::Binance, Some(id)) => format!("/aggTrades?symbol={native}&limit={lim}&fromId={}", id + 1),
            (Venue::Binance, None) => format!("/aggTrades?symbol={native}&limit={lim}"),
        };
        let v = self.get(&path).await?;
        Self::parse(parse_trades(self.venue, &v))
    }

    pub async fn server_time(&self) -> Result<i64, HttpError> {
        let path = match self.venue {
            Venue::Gate => "/spot/time",
            Venue::Mexc | Venue::Binance => "/time",
        };
        let v = self.get(path).await?;
        Self::parse(parse_time(self.venue, &v))
    }

    /// Open time of the oldest of the last 1000 daily candles (= listing day
    /// if younger than 1000 days). Gate carries `buy_start` instead.
    pub async fn first_day_ms(&self, native: &str) -> Result<Option<i64>, HttpError> {
        let path = match self.venue {
            Venue::Gate => format!("/spot/candlesticks?currency_pair={native}&interval=1d&limit=1000"),
            Venue::Mexc | Venue::Binance => format!("/klines?symbol={native}&interval=1d&limit=1000"),
        };
        let v = self.get(&path).await?;
        Ok(match self.venue {
            // Gate candles: [ts_seconds_string, ...]
            Venue::Gate => parse_first_kline(&v).map(|s| s * 1000),
            Venue::Mexc | Venue::Binance => parse_first_kline(&v),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unreadable_literal)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn books_parse_with_venue_time() {
        let g = json!({"current":1796545996208_i64,"update":1,"asks":[["0.00042","8412"],["0.0004201","43447"]],"bids":[["0.0004193","475079"]]});
        let (b, ts) = parse_book(Venue::Gate, &g).unwrap();
        assert_eq!(ts, Some(1_796_545_996_208));
        assert_eq!(b.asks.len(), 2);
        assert!((b.bids[0].0 - 0.000_419_3).abs() < 1e-15);
        let m = json!({"lastUpdateId":1,"bids":[["1.4014","2.16"]],"asks":[["1.4015","9.19"]],"timestamp":1796545983466_i64});
        assert_eq!(parse_book(Venue::Mexc, &m).unwrap().1, Some(1_796_545_983_466));
        let n = json!({"lastUpdateId":1,"bids":[["100.0","1.0"],["99.0","0"]],"asks":[]});
        let (b, ts) = parse_book(Venue::Binance, &n).unwrap();
        assert_eq!(ts, None);
        assert_eq!(b.bids.len(), 1, "zero-size levels dropped");
        assert!(b.mid().is_none());
        assert!(parse_book(Venue::Binance, &json!({"code":-1121,"msg":"Invalid symbol."})).is_err());
    }

    #[test]
    fn trade_sides_map_to_the_taker() {
        let g = json!([{"id":"15223381","create_time_ms":"1796545989149.917000","side":"sell","amount":"50480","price":"0.0004196"},
                       {"id":"15223382","create_time_ms":"1796545989150.1","side":"buy","amount":"1","price":"0.00042"}]);
        let t = parse_trades(Venue::Gate, &g).unwrap();
        assert_eq!(t[0].id, Some(15_223_381));
        assert_eq!(t[0].trade.ts_ms, 1_796_545_989_149);
        assert!(!t[0].trade.taker_buy && t[1].trade.taker_buy);
        let m = json!([{"id":null,"price":"1.4014","qty":"2.85","quoteQty":"3.99","time":1796545969490_i64,"isBuyerMaker":false,"tradeType":"BID"},
                       {"id":null,"price":"1.4013","qty":"1","time":1796545969491_i64,"isBuyerMaker":true}]);
        let t = parse_trades(Venue::Mexc, &m).unwrap();
        assert!(t[0].trade.taker_buy && !t[1].trade.taker_buy);
        assert_eq!(t[0].id, None);
        let b = json!([{"a":26129,"p":"0.01633102","q":"4.70443515","f":27781,"l":27781,"T":1498793709153_i64,"m":true,"M":true}]);
        let t = parse_trades(Venue::Binance, &b).unwrap();
        assert_eq!(t[0].id, Some(26129));
        assert!(!t[0].trade.taker_buy);
    }

    #[test]
    fn universe_joins_symbols_and_tickers() {
        let gs = json!([
            {"id":"MEME_USDT","base":"MEME","quote":"USDT","fee":"0.2","trade_status":"tradable","buy_start":1698998400},
            {"id":"OLD_USDT","base":"OLD","quote":"USDT","fee":"0.1","trade_status":"untradable","buy_start":0}
        ]);
        let gt = json!([{"currency_pair":"MEME_USDT","last":"0.0004196","quote_volume":"1352515.45","change_percentage":"-7.39"}]);
        let u = parse_universe(Venue::Gate, &gs, &gt).unwrap();
        assert_eq!(u.len(), 2);
        assert_eq!(u[0].symbol(), "MEME/USDT");
        assert_eq!(u[0].listed_at_ms, Some(1_698_998_400_000));
        assert!((u[0].maker_fee_bps.unwrap() - 20.0).abs() < 1e-9);
        assert!((u[0].vol_24h_usd - 1_352_515.45).abs() < 1e-6);
        assert!((u[0].change_24h_pct + 7.39).abs() < 1e-9);
        assert!(!u[1].tradable && u[1].listed_at_ms.is_none() && u[1].vol_24h_usd == 0.0);

        let ms = json!({"symbols":[{"symbol":"MXUSDT","status":"1","baseAsset":"MX","quoteAsset":"USDT","isSpotTradingAllowed":true,"makerCommission":"0","takerCommission":"0.0005"}]});
        let mt = json!([{"symbol":"MXUSDT","lastPrice":"1.4014","quoteVolume":"1836219.414","priceChangePercent":"0.001"}]);
        let u = parse_universe(Venue::Mexc, &ms, &mt).unwrap();
        assert!(u[0].tradable && u[0].maker_fee_bps == Some(0.0));
        assert!((u[0].change_24h_pct - 0.1).abs() < 1e-9);

        let bs = json!({"symbols":[{"symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","isSpotTradingAllowed":true},
                                   {"symbol":"XUSDT","status":"BREAK","baseAsset":"X","quoteAsset":"USDT"}]});
        let bt = json!([{"symbol":"BTCUSDT","lastPrice":"90000","quoteVolume":"1e9","priceChangePercent":"1.5"}]);
        let u = parse_universe(Venue::Binance, &bs, &bt).unwrap();
        assert!(u[0].tradable && !u[1].tradable && u[0].maker_fee_bps.is_none());
        assert!((u[0].change_24h_pct - 1.5).abs() < 1e-9);
    }

    #[test]
    fn eligibility_filters() {
        let c = |base: &str, quote: &str, vol: f64| CoinInfo {
            base: base.into(),
            quote: quote.into(),
            tradable: true,
            listed_at_ms: None,
            maker_fee_bps: None,
            last: 1.0,
            vol_24h_usd: vol,
            change_24h_pct: 0.0,
        };
        assert!(eligible(&c("MEME", "USDT", 1e5), 5e4));
        assert!(!eligible(&c("MEME", "USDT", 1e4), 5e4));
        assert!(!eligible(&c("MEME", "USDC", 1e5), 5e4));
        assert!(!eligible(&c("USDC", "USDT", 1e9), 5e4));
        assert!(!eligible(&c("BTC3L", "USDT", 1e9), 5e4));
        assert!(!eligible(&c("ETH5S", "USDT", 1e9), 5e4));
        assert!(!eligible(&c("BNBUP", "USDT", 1e9), 5e4));
        assert!(eligible(&c("SUPS", "USDT", 1e9), 5e4)); // ends in S, no digit
        assert!(eligible(&c("JUP", "USDT", 1e9), 5e4)); // ends in UP, not a leveraged token
        assert!(eligible(&c("C98", "USDT", 1e9), 5e4));
    }

    fn rt(id: Option<i64>, ts: i64, px: f64) -> RawTrade {
        RawTrade { id, trade: Trade { ts_ms: ts, px, qty: 1.0, taker_buy: true } }
    }

    #[test]
    fn cursor_dedupes_by_id_and_flags_gaps() {
        let mut c = TradeCursor::default();
        let (t, lost) = c.take_new(vec![rt(Some(3), 30, 1.0), rt(Some(1), 10, 1.0), rt(Some(2), 20, 1.0)], 1000);
        assert_eq!(t.iter().map(|t| t.ts_ms).collect::<Vec<_>>(), vec![10, 20, 30]);
        assert!(!lost);
        assert_eq!(c.last_id(), Some(3));
        let (t, lost) = c.take_new(vec![rt(Some(2), 20, 1.0), rt(Some(3), 30, 1.0), rt(Some(4), 40, 1.0)], 1000);
        assert_eq!(t.len(), 1);
        assert!(!lost);
        let (t, lost) = c.take_new(vec![rt(Some(7), 70, 1.0)], 1000);
        assert_eq!(t.len(), 1);
        assert!(lost, "ids 5-6 missing");
    }

    #[test]
    fn cursor_dedupes_by_time_and_key_without_ids() {
        let mut c = TradeCursor::default();
        let (t, _) = c.take_new(vec![rt(None, 10, 1.0), rt(None, 20, 1.0), rt(None, 20, 2.0)], 1000);
        assert_eq!(t.len(), 3);
        // the same page again plus one new print at the last ms and one later
        let (t, lost) = c.take_new(vec![rt(None, 10, 1.0), rt(None, 20, 1.0), rt(None, 20, 2.0), rt(None, 20, 3.0), rt(None, 25, 1.0)], 1000);
        assert_eq!(t.iter().map(|t| (t.ts_ms, t.px)).collect::<Vec<_>>(), vec![(20, 3.0), (25, 1.0)]);
        assert!(!lost);
        // a full page starting after the last seen ms may have lost prints
        let (_, lost) = c.take_new(vec![rt(None, 30, 1.0), rt(None, 31, 1.0)], 2);
        assert!(lost);
    }

    #[test]
    fn time_and_klines() {
        assert_eq!(parse_time(Venue::Gate, &json!({"server_time":1796545998872_i64})).unwrap(), 1_796_545_998_872);
        assert_eq!(parse_time(Venue::Binance, &json!({"serverTime":5})).unwrap(), 5);
        assert!(parse_time(Venue::Mexc, &json!({})).is_err());
        let k = json!([[1796515200000_i64,"1.4"],[1796428800000_i64,"1.3"]]);
        assert_eq!(parse_first_kline(&k), Some(1_796_428_800_000));
        assert_eq!(parse_first_kline(&json!([])), None);
        assert_eq!(parse_first_kline(&json!([["1698969600","1"]])), Some(1_698_969_600));
        assert_eq!(Venue::Gate.native("MEME", "USDT"), "MEME_USDT");
        assert_eq!(Venue::Mexc.native("MX", "USDT"), "MXUSDT");
    }
}
