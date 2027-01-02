//! Test double of the venue's public REST: a local HTTP server with a regular
//! trade tape. The limits are only ever tested here, never on the real venue.

use std::fmt::Write;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Debug, Default)]
struct Inner {
    /// Newest trade id; trade `a` happened at `a * step_ms`.
    last: AtomicU64,
    step_ms: u64,
    requests: AtomicUsize,
    /// Status and `Retry-After` answered from request number `.0` on.
    refuse: Mutex<Option<(usize, u16, Option<String>)>>,
    /// Value of the used-weight header.
    used: AtomicU64,
    /// Weight of every request by the venue's own table, refusals included.
    weight: AtomicU32,
    /// How long a depth snapshot takes to answer, ms.
    depth_ms: AtomicU64,
    /// Endpoints in the order the requests came; `<name> done` when a snapshot was answered.
    log: Mutex<Vec<String>>,
}

/// The venue's weight table (Binance docs, USD-M market data, read 2026-12-22), kept apart from the
/// one the code pays by.
fn table(name: &str, limit: u64, one_symbol: bool) -> u32 {
    match (name, limit) {
        ("depth", 1000) | ("aggTrades", _) => 20,
        ("klines", 0..=99) | ("exchangeInfo" | "time" | "openInterest", _) => 1,
        ("klines", 100..=499) => 2,
        ("klines", 500..=1000) => 5,
        ("klines", _) => 10,
        ("fundingInfo", _) => 0,
        ("24hr", _) => if one_symbol { 1 } else { 40 },
        ("bookTicker", _) => if one_symbol { 2 } else { 5 },
        other => panic!("no weight for {other:?}"),
    }
}

/// The same for spot (`/api/v3/<name>`, Binance docs, read 2026-12-22).
fn spot_table(name: &str, limit: u64) -> u32 {
    match (name, limit) {
        ("depth", 501..=1000) => 50,
        other => panic!("no spot weight for {other:?}"),
    }
}

/// Serves `/api/v3/depth` and `/fapi/v1/aggTrades`, `klines`, `depth`, `openInterest` and `time` until the runtime ends.
#[derive(Debug)]
pub struct MockVenue {
    pub base: String,
    inner: Arc<Inner>,
}

impl MockVenue {
    /// Every symbol has the trades `1..=last`, one per `step_ms`.
    pub async fn start(last: u64, step_ms: u64) -> Self {
        let inner = Arc::new(Inner { last: AtomicU64::new(last), step_ms, ..Inner::default() });
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let i = inner.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                tokio::spawn(answer(s, i.clone()));
            }
        });
        Self { base, inner }
    }

    /// Requests answered so far, refusals included.
    pub fn requests(&self) -> usize {
        self.inner.requests.load(Ordering::SeqCst)
    }

    /// Request weight received so far.
    pub fn weight(&self) -> u32 {
        self.inner.weight.load(Ordering::SeqCst)
    }

    /// What was asked, in order (see [`Inner::log`]).
    pub fn log(&self) -> Vec<String> {
        self.inner.log.lock().expect("log").clone()
    }

    /// Makes every depth snapshot take `ms`.
    pub fn slow_depth(&self, ms: u64) {
        self.inner.depth_ms.store(ms, Ordering::SeqCst);
    }

    /// Moves the newest trade.
    pub fn trade_until(&self, last: u64) {
        self.inner.last.store(last, Ordering::SeqCst);
    }

    /// Time of the newest trade.
    pub fn now(&self) -> i64 {
        (self.inner.last.load(Ordering::SeqCst) * self.inner.step_ms).try_into().expect("ms")
    }

    /// Answers `status` after `ok` more good answers.
    pub fn refuse_after(&self, ok: usize, status: u16, retry_after: Option<&str>) {
        *self.inner.refuse.lock().expect("refuse") = Some((self.requests() + ok, status, retry_after.map(str::to_string)));
    }

    pub fn recover(&self) {
        *self.inner.refuse.lock().expect("refuse") = None;
    }

    /// Weight of the whole IP the venue reports.
    pub fn report_used(&self, weight: u64) {
        self.inner.used.store(weight, Ordering::SeqCst);
    }
}

async fn answer(mut s: TcpStream, v: Arc<Inner>) {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut chunk).await {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let target = head.split(' ').nth(1).unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let param = |k: &str| query.split('&').find_map(|kv| kv.split_once('=').filter(|(n, _)| *n == k).map(|(_, v)| v.to_string()));
    let from_id: Option<u64> = param("fromId").and_then(|x| x.parse().ok());
    let n = v.requests.fetch_add(1, Ordering::SeqCst) + 1;
    let name = path.rsplit('/').next().unwrap_or_default();
    let limit = param("limit").and_then(|x| x.parse().ok()).unwrap_or(500);
    let weight = if path.starts_with("/api/v3/") { spot_table(name, limit) } else { table(name, limit, param("symbol").is_some()) };
    v.weight.fetch_add(weight, Ordering::SeqCst);
    v.log.lock().expect("log").push(name.to_string());
    if name == "depth" {
        tokio::time::sleep(Duration::from_millis(v.depth_ms.load(Ordering::SeqCst))).await;
    }
    let refuse = v.refuse.lock().expect("refuse").clone().filter(|r| n > r.0);
    let mut headers = format!("X-MBX-USED-WEIGHT-1M: {}\r\n", v.used.load(Ordering::SeqCst));
    let (status, body) = if let Some((_, status, retry)) = refuse {
        if let Some(r) = retry {
            let _ = write!(headers, "Retry-After: {r}\r\n");
        }
        (status, r#"{"code":-1003,"msg":"Too many requests"}"#.to_string())
    } else if path.ends_with("/klines") {
        (200, r#"[[60000,"1","2","0.5","1.5","10",119999,"15",3,"5","7","0"]]"#.to_string())
    } else if path.ends_with("/depth") {
        (200, r#"{"lastUpdateId":102,"T":1,"bids":[["100","1"]],"asks":[["101","1"]]}"#.to_string())
    } else if path.ends_with("/openInterest") {
        (200, r#"{"openInterest":"5","symbol":"BTCUSDT","time":1}"#.to_string())
    } else if path.ends_with("/time") {
        (200, r#"{"serverTime":1}"#.to_string())
    } else {
        (200, trades(&v, from_id, limit))
    };
    let msg = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}", body.len());
    if name == "depth" {
        v.log.lock().expect("log").push("depth done".to_string());
    }
    let _ = s.write_all(msg.as_bytes()).await;
    let _ = s.shutdown().await;
}

fn trades(v: &Inner, from_id: Option<u64>, limit: u64) -> String {
    let last = v.last.load(Ordering::SeqCst);
    let start = from_id.unwrap_or((last + 1).saturating_sub(limit)).max(1);
    let end = (start + limit - 1).min(last);
    let rows: Vec<String> =
        (start..=end).map(|a| format!(r#"{{"a":{a},"p":"100.5","q":"2","f":{a},"l":{a},"T":{},"m":{}}}"#, a * v.step_ms, a.is_multiple_of(2))).collect();
    format!("[{}]", rows.join(","))
}
