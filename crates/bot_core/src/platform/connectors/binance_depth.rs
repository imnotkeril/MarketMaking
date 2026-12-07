//! Binance USD-M diff-depth feed for the terminal's deep local book (F2-06).
//!
//! `<symbol>@depth@100ms` on the `/public` socket carries every changed level
//! with `U` (first update id), `u` (last) and `pu` (the previous frame's `u`);
//! the REST snapshot `/fapi/v1/depth?limit=1000` gives `lastUpdateId`. This
//! module only parses and transports: continuity and the book itself live in
//! `platform::terminal::book`, which asks for a fresh snapshot through
//! [`DepthCtl::resync`] whenever continuity breaks.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use rust_decimal::Decimal;
use serde::Deserialize;
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

const WS_PUBLIC: &str = "wss://fstream.binance.com/public/stream?streams=";
const REST: &str = "https://fapi.binance.com";
/// Levels per side in the REST snapshot (weight 20).
pub const SNAPSHOT_LIMIT: u32 = 1000;
/// No diff for this long ends the session (BTC sends ~10 frames/s).
const STALE: Duration = Duration::from_secs(10);

/// One `depthUpdate` frame: absolute sizes, 0 = level removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepthDiff {
    /// `U`: first update id in this frame.
    pub first: u64,
    /// `u`: last update id in this frame.
    pub last: u64,
    /// `pu`: `u` of the previous frame.
    pub prev: u64,
    /// `T`: transaction time, ms.
    pub ts: i64,
    pub bids: Vec<(Decimal, Decimal)>,
    pub asks: Vec<(Decimal, Decimal)>,
}

/// REST depth snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepthSnapshot {
    pub last_update_id: u64,
    /// `T`: transaction time, ms.
    pub ts: i64,
    pub bids: Vec<(Decimal, Decimal)>,
    pub asks: Vec<(Decimal, Decimal)>,
}

/// What the feed hands to the book task.
#[derive(Debug, Clone)]
pub enum DepthMsg {
    /// A new socket session started: drop the local book and wait for a snapshot.
    Reset(String),
    Diff(DepthDiff),
    Snapshot(DepthSnapshot),
}

/// Control handle shared by the feed and the book task.
#[derive(Debug, Default)]
pub struct DepthCtl {
    /// Signalled by the book task when it needs a (new) REST snapshot.
    pub resync: Notify,
}

#[derive(Deserialize)]
struct Envelope {
    data: RawDiff,
}

#[derive(Deserialize)]
struct RawDiff {
    e: String,
    #[serde(rename = "U")]
    first: u64,
    u: u64,
    pu: u64,
    #[serde(rename = "T")]
    ts: i64,
    b: Vec<(Decimal, Decimal)>,
    a: Vec<(Decimal, Decimal)>,
}

#[derive(Deserialize)]
struct RawSnapshot {
    #[serde(rename = "lastUpdateId")]
    last_update_id: u64,
    #[serde(rename = "T", default)]
    ts: i64,
    bids: Vec<(Decimal, Decimal)>,
    asks: Vec<(Decimal, Decimal)>,
}

/// Parses one combined-stream frame; `None` for anything but a `depthUpdate`.
#[must_use]
pub fn parse_diff(text: &str) -> Option<DepthDiff> {
    let env: Envelope = serde_json::from_str(text).ok()?;
    let d = env.data;
    (d.e == "depthUpdate").then_some(DepthDiff { first: d.first, last: d.u, prev: d.pu, ts: d.ts, bids: d.b, asks: d.a })
}

/// Parses a REST `/fapi/v1/depth` body.
///
/// # Errors
/// Malformed JSON.
pub fn parse_snapshot(text: &str) -> Result<DepthSnapshot, String> {
    let r: RawSnapshot = serde_json::from_str(text).map_err(|e| format!("depth snapshot: {e}"))?;
    Ok(DepthSnapshot { last_update_id: r.last_update_id, ts: r.ts, bids: r.bids, asks: r.asks })
}

/// Fetches the REST snapshot.
///
/// # Errors
/// Transport, HTTP status or decode failure.
pub async fn fetch_snapshot(http: &reqwest::Client, symbol: &str) -> Result<DepthSnapshot, String> {
    let url = format!("{REST}/fapi/v1/depth?symbol={symbol}&limit={SNAPSHOT_LIMIT}");
    let resp = http.get(&url).send().await.map_err(|e| format!("GET {url}: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("GET {url}: HTTP {status}"));
    }
    parse_snapshot(&resp.text().await.map_err(|e| format!("GET {url}: {e}"))?)
}

/// Socket URL for a symbol.
#[must_use]
pub fn ws_url(symbol: &str) -> String {
    format!("{WS_PUBLIC}{}@depth@100ms", symbol.to_ascii_lowercase())
}

/// Runs the feed until `tx` closes: reconnects with backoff, announces each
/// session with [`DepthMsg::Reset`], fetches a snapshot after the first diff
/// of a session and whenever the book task signals `ctl.resync`.
pub async fn run(symbol: String, http: reqwest::Client, ctl: Arc<DepthCtl>, tx: mpsc::Sender<DepthMsg>) {
    let mut attempt: u32 = 0;
    loop {
        let reason = tokio::select! {
            () = tx.closed() => return,
            r = session(&symbol, &http, &ctl, &tx) => match r {
                Ok(()) => return,
                Err((reason, had_data)) => {
                    if had_data { attempt = 0; }
                    reason
                }
            },
        };
        attempt = attempt.saturating_add(1);
        let delay = Duration::from_millis(500u64.saturating_mul(1 << attempt.min(6))).min(Duration::from_secs(30));
        warn!(symbol, attempt, %reason, "depth socket lost, reconnecting");
        tokio::select! {
            () = tx.closed() => return,
            () = tokio::time::sleep(delay) => {}
        }
    }
}

/// One socket session. `Ok` = consumer gone; `Err((reason, had_data))`.
async fn session(
    symbol: &str,
    http: &reqwest::Client,
    ctl: &DepthCtl,
    tx: &mpsc::Sender<DepthMsg>,
) -> Result<(), (String, bool)> {
    let (ws, _) = tokio_tungstenite::connect_async(ws_url(symbol)).await.map_err(|e| (format!("connect: {e}"), false))?;
    let (_write, mut read) = ws.split();
    info!(symbol, "depth socket connected");
    if tx.send(DepthMsg::Reset("new session".into())).await.is_err() {
        return Ok(());
    }
    let mut had_data = false;
    let mut want_snapshot = true;
    loop {
        let msg = tokio::select! {
            () = ctl.resync.notified() => { want_snapshot = true; continue; }
            r = tokio::time::timeout(STALE, read.next()) => r,
        };
        let text = match msg {
            Err(_) => return Err((format!("stale: no depth for {}s", STALE.as_secs()), had_data)),
            Ok(None) => return Err(("stream ended".into(), had_data)),
            Ok(Some(Err(e))) => return Err((format!("read: {e}"), had_data)),
            Ok(Some(Ok(Message::Text(t)))) => t,
            Ok(Some(Ok(Message::Close(f)))) => return Err((format!("closed: {f:?}"), had_data)),
            Ok(Some(Ok(_))) => continue,
        };
        let Some(diff) = parse_diff(text.as_str()) else { continue };
        had_data = true;
        if tx.send(DepthMsg::Diff(diff)).await.is_err() {
            return Ok(());
        }
        // Snapshot after a buffered diff, so the book can bridge the two.
        if want_snapshot {
            want_snapshot = false;
            match fetch_snapshot(http, symbol).await {
                Ok(s) => {
                    if tx.send(DepthMsg::Snapshot(s)).await.is_err() {
                        return Ok(());
                    }
                }
                Err(e) => return Err((format!("snapshot: {e}"), had_data)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    // Recorded 2026-12-07 shape (fstream.binance.com/public, btcusdt@depth@100ms).
    pub(crate) const DIFF: &str = r#"{"stream":"btcusdt@depth@100ms","data":{"e":"depthUpdate","E":1796597495869,"T":1796597495868,"s":"BTCUSDT","U":100,"u":105,"pu":99,"b":[["45672.50","0.393"],["45600.00","0"]],"a":[["45672.60","1.516"]]}}"#;
    const SNAPSHOT: &str = r#"{"lastUpdateId":102,"E":1796597495900,"T":1796597495890,"bids":[["45672.50","0.300"],["45672.40","0.002"]],"asks":[["45672.60","1.000"],["45672.70","0.006"]]}"#;

    #[test]
    fn should_parse_depth_update_with_ids_and_zero_size_removal() {
        let d = parse_diff(DIFF).unwrap();
        assert_eq!((d.first, d.last, d.prev, d.ts), (100, 105, 99, 1_796_597_495_868));
        assert_eq!(d.bids, vec![(dec!(45672.50), dec!(0.393)), (dec!(45600.00), dec!(0))]);
        assert_eq!(d.asks, vec![(dec!(45672.60), dec!(1.516))]);
    }

    #[test]
    fn should_parse_rest_snapshot() {
        let s = parse_snapshot(SNAPSHOT).unwrap();
        assert_eq!(s.last_update_id, 102);
        assert_eq!(s.bids.len(), 2);
        assert_eq!(s.asks[1], (dec!(45672.70), dec!(0.006)));
    }

    #[test]
    fn should_ignore_other_frames_and_garbage() {
        assert!(parse_diff(r#"{"stream":"x","data":{"e":"aggTrade"}}"#).is_none());
        assert!(parse_diff("not json").is_none());
        assert!(parse_snapshot("{}").is_err());
        assert_eq!(ws_url("BTCUSDT"), "wss://fstream.binance.com/public/stream?streams=btcusdt@depth@100ms");
    }
}
