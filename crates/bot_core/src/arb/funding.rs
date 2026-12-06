//! S6-ARB spot-perp funding / basis from public REST (Binance USD-M, Bybit
//! linear, OKX swap). No keys: only public market endpoints. Parsing is pure
//! (tested on fixtures); [`FundingClient`] does the HTTP.

use std::time::Duration;

use serde_json::Value;

use super::math::{basis_bps, carry_net_apr_pct, funding_apr_pct};

/// Perp venues polled for funding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PerpVenue {
    Binance,
    Bybit,
    Okx,
}

impl PerpVenue {
    pub const ALL: [Self; 3] = [Self::Binance, Self::Bybit, Self::Okx];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Binance => "binance",
            Self::Bybit => "bybit",
            Self::Okx => "okx",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// Live funding state of one perp.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FundingSnap {
    /// Rate for the current period (what the next settlement pays), fraction.
    pub predicted: Option<f64>,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    pub next_ms: Option<i64>,
    /// Interval reported by the venue (Bybit), hours.
    pub interval_h: Option<f64>,
}

/// One settled funding print.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FundingPrint {
    pub time_ms: i64,
    pub rate: f64,
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if !s.is_empty() => s.parse().ok(),
        _ => None,
    }
}

fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) if !s.is_empty() => s.parse().ok(),
        _ => None,
    }
}

/// `GET fapi/v1/premiumIndex?symbol=`.
#[must_use]
pub fn parse_binance_premium(v: &Value) -> FundingSnap {
    FundingSnap {
        predicted: num(&v["lastFundingRate"]),
        mark: num(&v["markPrice"]),
        index: num(&v["indexPrice"]),
        next_ms: int(&v["nextFundingTime"]).filter(|t| *t > 0),
        interval_h: None,
    }
}

/// `GET fapi/v1/fundingRate` (array).
#[must_use]
pub fn parse_binance_history(v: &Value) -> Vec<FundingPrint> {
    rows(v, "fundingTime", "fundingRate")
}

/// `GET /v5/market/tickers?category=linear&symbol=`.
#[must_use]
pub fn parse_bybit_ticker(v: &Value) -> FundingSnap {
    let t = &v["result"]["list"][0];
    FundingSnap {
        predicted: num(&t["fundingRate"]),
        mark: num(&t["markPrice"]),
        index: num(&t["indexPrice"]),
        next_ms: int(&t["nextFundingTime"]).filter(|t| *t > 0),
        interval_h: num(&t["fundingIntervalHour"]).filter(|h| *h > 0.0),
    }
}

/// `GET /v5/market/funding/history`.
#[must_use]
pub fn parse_bybit_history(v: &Value) -> Vec<FundingPrint> {
    rows(&v["result"]["list"], "fundingRateTimestamp", "fundingRate")
}

/// `GET /api/v5/public/funding-rate?instId=` (rate + next time; mark / index
/// come from two more endpoints, see [`parse_okx_px`]).
#[must_use]
pub fn parse_okx_funding(v: &Value) -> FundingSnap {
    let d = &v["data"][0];
    FundingSnap {
        predicted: num(&d["fundingRate"]),
        // `fundingTime` = the settlement the current rate applies to.
        next_ms: int(&d["fundingTime"]).filter(|t| *t > 0),
        ..FundingSnap::default()
    }
}

/// `data[0][field]` of an OKX response (`markPx`, `idxPx`).
#[must_use]
pub fn parse_okx_px(v: &Value, field: &str) -> Option<f64> {
    num(&v["data"][0][field])
}

/// `GET /api/v5/public/funding-rate-history` (realized rate preferred).
#[must_use]
pub fn parse_okx_history(v: &Value) -> Vec<FundingPrint> {
    let Some(arr) = v["data"].as_array() else { return Vec::new() };
    let mut out: Vec<FundingPrint> = arr
        .iter()
        .filter_map(|x| Some(FundingPrint { time_ms: int(&x["fundingTime"])?, rate: num(&x["realizedRate"]).or_else(|| num(&x["fundingRate"]))? }))
        .collect();
    out.sort_by_key(|p| p.time_ms);
    out
}

fn rows(v: &Value, t: &str, r: &str) -> Vec<FundingPrint> {
    let Some(arr) = v.as_array() else { return Vec::new() };
    let mut out: Vec<FundingPrint> = arr.iter().filter_map(|x| Some(FundingPrint { time_ms: int(&x[t])?, rate: num(&x[r])? })).collect();
    out.sort_by_key(|p| p.time_ms);
    out.dedup_by_key(|p| p.time_ms);
    out
}

/// Median spacing of the prints in hours (8 when unknown).
#[must_use]
pub fn interval_from_prints(prints: &[FundingPrint]) -> f64 {
    let mut d: Vec<i64> = prints.windows(2).map(|w| w[1].time_ms - w[0].time_ms).filter(|d| *d > 0).collect();
    if d.is_empty() {
        return 8.0;
    }
    d.sort_unstable();
    let h = d[d.len() / 2] as f64 / 3.6e6;
    // venues settle on whole hours; snap jitter away
    h.round().max(1.0)
}

/// Carry cost assumptions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarryCfg {
    pub rt_cost_bps: f64,
    pub hold_days: f64,
    pub leverage: f64,
}

/// Everything the dashboard shows for one (venue, coin).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FundingSummary {
    pub predicted_bps: Option<f64>,
    pub last_bps: Option<f64>,
    pub interval_h: f64,
    pub predicted_apr_pct: Option<f64>,
    pub avg7d_apr_pct: Option<f64>,
    pub avg30d_apr_pct: Option<f64>,
    pub neg_share_30d_pct: Option<f64>,
    pub basis_bps: Option<f64>,
    pub carry_now_apr_pct: Option<f64>,
    pub carry_30d_apr_pct: Option<f64>,
}

fn mean_apr(prints: &[FundingPrint], since_ms: i64, interval_h: f64) -> Option<f64> {
    let v: Vec<f64> = prints.iter().filter(|p| p.time_ms >= since_ms).map(|p| p.rate).collect();
    (!v.is_empty()).then(|| funding_apr_pct(v.iter().sum::<f64>() / v.len() as f64, interval_h))
}

/// Combines the live snapshot and the settled history.
#[must_use]
pub fn summarize(snap: &FundingSnap, prints: &[FundingPrint], now_ms: i64, cfg: CarryCfg) -> FundingSummary {
    let interval_h = snap.interval_h.unwrap_or_else(|| interval_from_prints(prints));
    let day = 86_400_000;
    let predicted_apr_pct = snap.predicted.map(|r| funding_apr_pct(r, interval_h));
    let avg30d_apr_pct = mean_apr(prints, now_ms - 30 * day, interval_h);
    let recent: Vec<&FundingPrint> = prints.iter().filter(|p| p.time_ms >= now_ms - 30 * day).collect();
    let carry = |apr: f64| carry_net_apr_pct(apr, cfg.rt_cost_bps, cfg.hold_days, cfg.leverage);
    FundingSummary {
        predicted_bps: snap.predicted.map(|r| r * 1e4),
        last_bps: prints.last().map(|p| p.rate * 1e4),
        interval_h,
        predicted_apr_pct,
        avg7d_apr_pct: mean_apr(prints, now_ms - 7 * day, interval_h),
        avg30d_apr_pct,
        neg_share_30d_pct: (!recent.is_empty())
            .then(|| recent.iter().filter(|p| p.rate < 0.0).count() as f64 / recent.len() as f64 * 100.0),
        basis_bps: match (snap.mark, snap.index) {
            (Some(m), Some(i)) => basis_bps(m, i),
            _ => None,
        },
        carry_now_apr_pct: predicted_apr_pct.map(carry),
        carry_30d_apr_pct: avg30d_apr_pct.map(carry),
    }
}

/// Public REST client for the funding endpoints.
#[derive(Clone)]
pub struct FundingClient {
    http: reqwest::Client,
}

impl FundingClient {
    /// # Errors
    /// If the HTTP client cannot be built.
    pub fn new() -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent("mm-arb-monitor/0.1 (paper, public data)")
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { http })
    }

    async fn get(&self, url: &str) -> Result<Value, String> {
        let r = self.http.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
        let status = r.status();
        if !status.is_success() {
            return Err(format!("{url}: HTTP {status}"));
        }
        r.json::<Value>().await.map_err(|e| format!("{url}: {e}"))
    }

    /// Live funding / mark / index.
    ///
    /// # Errors
    /// On HTTP or decode failure.
    pub async fn snapshot(&self, venue: PerpVenue, coin: &str) -> Result<FundingSnap, String> {
        match venue {
            PerpVenue::Binance => {
                Ok(parse_binance_premium(&self.get(&format!("https://fapi.binance.com/fapi/v1/premiumIndex?symbol={coin}USDT")).await?))
            }
            PerpVenue::Bybit => Ok(parse_bybit_ticker(
                &self.get(&format!("https://api.bybit.com/v5/market/tickers?category=linear&symbol={coin}USDT")).await?,
            )),
            PerpVenue::Okx => {
                let inst = format!("{coin}-USDT-SWAP");
                let mut s = parse_okx_funding(&self.get(&format!("https://www.okx.com/api/v5/public/funding-rate?instId={inst}")).await?);
                s.mark = parse_okx_px(
                    &self.get(&format!("https://www.okx.com/api/v5/public/mark-price?instType=SWAP&instId={inst}")).await?,
                    "markPx",
                );
                s.index = parse_okx_px(&self.get(&format!("https://www.okx.com/api/v5/market/index-tickers?instId={coin}-USDT")).await?, "idxPx");
                Ok(s)
            }
        }
    }

    /// Settled funding prints from `start_ms` (one page: ~30 days at 8 h).
    ///
    /// # Errors
    /// On HTTP or decode failure.
    pub async fn history(&self, venue: PerpVenue, coin: &str, start_ms: i64) -> Result<Vec<FundingPrint>, String> {
        let mut p = match venue {
            PerpVenue::Binance => parse_binance_history(
                &self.get(&format!("https://fapi.binance.com/fapi/v1/fundingRate?symbol={coin}USDT&startTime={start_ms}&limit=1000")).await?,
            ),
            PerpVenue::Bybit => parse_bybit_history(
                &self.get(&format!("https://api.bybit.com/v5/market/funding/history?category=linear&symbol={coin}USDT&limit=200")).await?,
            ),
            PerpVenue::Okx => parse_okx_history(
                &self.get(&format!("https://www.okx.com/api/v5/public/funding-rate-history?instId={coin}-USDT-SWAP&limit=100")).await?,
            ),
        };
        p.retain(|x| x.time_ms >= start_ms);
        Ok(p)
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, clippy::unreadable_literal)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_binance() {
        let s = parse_binance_premium(&json!({"symbol":"BTCUSDT","markPrice":"90010.5","indexPrice":"90000.0",
            "lastFundingRate":"0.00010000","nextFundingTime":1765008000000_i64,"time":1765000000000_i64}));
        assert_eq!(s.predicted, Some(0.0001));
        assert!((basis_bps(s.mark.unwrap(), s.index.unwrap()).unwrap() - 1.166_666).abs() < 1e-4);
        assert_eq!(s.next_ms, Some(1_765_008_000_000));
        let h = parse_binance_history(&json!([
            {"symbol":"BTCUSDT","fundingTime":1764979200000_i64,"fundingRate":"-0.00002"},
            {"symbol":"BTCUSDT","fundingTime":1764950400000_i64,"fundingRate":"0.00005"}]));
        assert_eq!(h.len(), 2);
        assert!(h[0].time_ms < h[1].time_ms);
        assert!((interval_from_prints(&h) - 8.0).abs() < 1e-12);
    }

    #[test]
    fn parses_bybit_and_okx() {
        let s = parse_bybit_ticker(&json!({"retCode":0,"result":{"list":[{"symbol":"ETHUSDT","markPrice":"3000","indexPrice":"3001",
            "fundingRate":"0.0001","nextFundingTime":"1765008000000","fundingIntervalHour":"8"}]}}));
        assert_eq!((s.predicted, s.interval_h, s.next_ms), (Some(0.0001), Some(8.0), Some(1_765_008_000_000)));
        let h = parse_bybit_history(&json!({"result":{"list":[{"symbol":"ETHUSDT","fundingRate":"0.0001","fundingRateTimestamp":"1764979200000"}]}}));
        assert_eq!(h.len(), 1);
        let o = parse_okx_funding(&json!({"code":"0","data":[{"instId":"BTC-USDT-SWAP","fundingRate":"0.00003","nextFundingRate":"","fundingTime":"1765008000000"}]}));
        assert_eq!(o.predicted, Some(0.00003));
        assert_eq!(parse_okx_px(&json!({"data":[{"markPx":"90000.1"}]}), "markPx"), Some(90_000.1));
        let oh = parse_okx_history(&json!({"data":[{"fundingTime":"1764979200000","fundingRate":"0.0001","realizedRate":"0.00009"}]}));
        assert_eq!(oh[0].rate, 0.00009);
        assert!(parse_okx_history(&json!({"code":"50011"})).is_empty());
    }

    #[test]
    fn summary_math() {
        let day = 86_400_000_i64;
        let now = 100 * day;
        // 30 prints 8 h apart over the last 10 days, alternating 1 bp / -1 bp, the last one +1 bp
        let prints: Vec<FundingPrint> =
            (0..30).map(|i| FundingPrint { time_ms: now - (29 - i) * 8 * 3_600_000, rate: if i % 2 == 1 { 0.0001 } else { -0.0001 } }).collect();
        let snap = FundingSnap { predicted: Some(0.0001), mark: Some(100.0), index: Some(100.0), next_ms: None, interval_h: None };
        let cfg = CarryCfg { rt_cost_bps: 25.0, hold_days: 30.0, leverage: 3.0 };
        let s = summarize(&snap, &prints, now, cfg);
        assert!((s.interval_h - 8.0).abs() < 1e-12);
        assert!((s.predicted_apr_pct.unwrap() - 10.95).abs() < 1e-9);
        assert!(s.avg30d_apr_pct.unwrap().abs() < 1e-9); // mean 0
        assert!((s.neg_share_30d_pct.unwrap() - 50.0).abs() < 1e-9);
        assert_eq!(s.last_bps, Some(1.0));
        assert_eq!(s.basis_bps, Some(0.0));
        assert!((s.carry_now_apr_pct.unwrap() - carry_net_apr_pct(10.95, 25.0, 30.0, 3.0)).abs() < 1e-12);
        assert!(s.carry_30d_apr_pct.unwrap() < 0.0);
    }
}
