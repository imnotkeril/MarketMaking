//! Public candle history for the terminal chart (F2-05): Binance USD-M
//! `/fapi/v1/klines`, no keys. The live bar is built in the browser from the
//! `tm_trades` feed; this only serves history.

use std::sync::Arc;
use std::time::Duration;

use dashboard_api::serializers::TmKlineDto;
use dashboard_api::terminal::KlinesFn;

const REST: &str = "https://fapi.binance.com";

/// Parses the venue's array-of-arrays answer
/// (`[open_time, "o", "h", "l", "c", "v", close_time, ...]`).
///
/// # Errors
/// On a shape the venue does not send.
pub fn parse(body: &serde_json::Value) -> Result<Vec<TmKlineDto>, String> {
    let rows = body.as_array().ok_or("klines: not an array")?;
    let num = |v: &serde_json::Value| -> Option<f64> { v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_f64()) };
    rows.iter()
        .map(|r| {
            let a = r.as_array().filter(|a| a.len() >= 6).ok_or("klines: short row")?;
            Ok(TmKlineDto {
                t: a[0].as_i64().ok_or("klines: open time")?,
                o: num(&a[1]).ok_or("klines: open")?,
                h: num(&a[2]).ok_or("klines: high")?,
                l: num(&a[3]).ok_or("klines: low")?,
                c: num(&a[4]).ok_or("klines: close")?,
                v: num(&a[5]).ok_or("klines: volume")?,
            })
        })
        .collect()
}

/// Fetches up to `limit` candles ending now.
///
/// # Errors
/// Transport, HTTP status or decode failure.
pub async fn fetch(http: &reqwest::Client, symbol: &str, interval: &str, limit: u16) -> Result<Vec<TmKlineDto>, String> {
    let resp = http
        .get(format!("{REST}/fapi/v1/klines"))
        .query(&[("symbol", symbol), ("interval", interval), ("limit", &limit.to_string())])
        .send()
        .await
        .map_err(|e| format!("klines: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("klines: venue answered {status}"));
    }
    let body: serde_json::Value = resp.json().await.map_err(|e| format!("klines: {e}"))?;
    parse(&body)
}

/// The fetcher the terminal API calls (own HTTP client, 8 s timeout).
///
/// # Errors
/// If the HTTP client cannot be built.
pub fn fetcher() -> Result<KlinesFn, String> {
    let http = reqwest::Client::builder()
        .user_agent("mm-terminal/0.1")
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    Ok(Arc::new(move |symbol, interval, limit| {
        let http = http.clone();
        Box::pin(async move { fetch(&http, &symbol, &interval, limit).await })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_venue_rows() {
        let body = serde_json::json!([
            [1_700_000_000_000_i64, "100.5", "101", "99.5", "100.8", "12.345", 1_700_000_059_999_i64, "1244", 42, "6", "600", "0"],
            [1_700_000_060_000_i64, "100.8", "100.9", "100.1", "100.2", "3", 1_700_000_119_999_i64, "300", 7, "1", "100", "0"]
        ]);
        let k = parse(&body).expect("parse");
        assert_eq!(k.len(), 2);
        assert_eq!(k[0], TmKlineDto { t: 1_700_000_000_000, o: 100.5, h: 101.0, l: 99.5, c: 100.8, v: 12.345 });
        assert!((k[1].c - 100.2).abs() < f64::EPSILON);
        assert!(parse(&serde_json::json!({ "code": -1121 })).is_err());
        assert!(parse(&serde_json::json!([[1, "1"]])).is_err());
    }
}
