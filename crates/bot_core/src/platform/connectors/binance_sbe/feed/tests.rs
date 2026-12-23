//! The feed against a mock venue in this process (websocket and REST on 127.0.0.1). No call leaves it.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use futures_util::SinkExt;
use rust_decimal_macros::dec;
use shared_core::market::{Kind, MarketData, Subscription, VenueId};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use super::*;
use crate::platform::connectors::binance_sbe::tests::{BbaSpec, DepthSpec, Ext, TradesSpec, BBA_FRAME, DIFF_FRAME, TRADES_FRAME};
use crate::platform::connectors::binance_sbe::RawLevel;
use crate::platform::connectors::LegacySpot;
use crate::platform::terminal::rest_budget::{self, weight, VenueBudget};

const KEY: &str = "test-key-not-real";
/// The update id before the first of [`DIFF_FRAME`].
const BEFORE_DIFF: u64 = 64_000_000_000;

// ---------- the mock venue ----------

/// What the mock does on one websocket connection, in order; after the last step the connection stays open.
#[derive(Clone)]
enum Step {
    Bin(Vec<u8>),
    Text(String),
    /// Ping with this payload and wait for the pong that repeats it.
    Ping(&'static [u8]),
    Wait(u64),
    /// A close frame, as at the 24 h mark.
    Close,
    /// The connection just dies.
    Drop,
}

#[derive(Clone)]
enum Conn {
    Serve(Vec<Step>),
    /// The upgrade is answered with this status and `Retry-After: 1`.
    Refuse(u16),
}

#[derive(Default)]
struct Seen {
    /// `(path and query, API key header)` per upgrade.
    upgrades: Mutex<Vec<(String, Option<String>)>>,
    connections: AtomicUsize,
    snapshots: AtomicUsize,
    pongs: AtomicUsize,
}

struct Mock {
    ws: String,
    rest: String,
    seen: Arc<Seen>,
}

impl Mock {
    /// Connection `n` follows `conns[n]` and snapshot request `n` gets `snapshots[n]`; the last of each repeats.
    async fn start(conns: Vec<Conn>, snapshots: Vec<(u16, String)>) -> Self {
        let seen = Arc::new(Seen::default());
        let ws = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rest = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock = Self {
            ws: format!("ws://{}/stream?streams=", ws.local_addr().unwrap()),
            rest: format!("http://{}", rest.local_addr().unwrap()),
            seen: seen.clone(),
        };
        let s = seen.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = ws.accept().await {
                let n = s.connections.fetch_add(1, Ordering::SeqCst);
                let conn = conns[n.min(conns.len() - 1)].clone();
                tokio::spawn(serve(stream, conn, s.clone()));
            }
        });
        tokio::spawn(async move {
            while let Ok((stream, _)) = rest.accept().await {
                tokio::spawn(answer(stream, snapshots.clone(), seen.clone()));
            }
        });
        mock
    }

    fn source(&self) -> SbeSource {
        SbeSource {
            key: ApiKey::read(|_| Some(KEY.into())).unwrap(),
            ws: self.ws.clone(),
            budget: VenueBudget::isolated(),
            snapshot_every: Duration::from_millis(50),
        }
    }

    fn connections(&self) -> usize {
        self.seen.connections.load(Ordering::SeqCst)
    }

    fn snapshots(&self) -> usize {
        self.seen.snapshots.load(Ordering::SeqCst)
    }
}

async fn request_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let Ok(b) = stream.read_u8().await else { break };
        head.push(b);
    }
    String::from_utf8_lossy(&head).into_owned()
}

async fn respond(stream: &mut TcpStream, status: u16, body: &str) {
    let retry = if status == 200 { "" } else { "retry-after: 1\r\n" };
    let out = format!("HTTP/1.1 {status} X\r\n{retry}content-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let _ = stream.write_all(out.as_bytes()).await;
}

async fn answer(mut stream: TcpStream, snapshots: Vec<(u16, String)>, seen: Arc<Seen>) {
    let head = request_head(&mut stream).await;
    if head.starts_with("GET /time") {
        let now = format!(r#"{{"serverTime":{}}}"#, Utc::now().timestamp_millis());
        respond(&mut stream, 200, &now).await;
    } else if head.starts_with("GET /depth?symbol=BTCUSDT&limit=1000 ") {
        let n = seen.snapshots.fetch_add(1, Ordering::SeqCst);
        let (status, body) = &snapshots[n.min(snapshots.len() - 1)];
        respond(&mut stream, *status, body).await;
    } else {
        respond(&mut stream, 404, "").await;
    }
}

#[allow(clippy::result_large_err)] // the handshake callback's signature is tungstenite's
async fn serve(mut stream: TcpStream, conn: Conn, seen: Arc<Seen>) {
    let steps = match conn {
        Conn::Refuse(status) => {
            request_head(&mut stream).await;
            respond(&mut stream, status, "").await;
            return;
        }
        Conn::Serve(steps) => steps,
    };
    let note = |req: &Request, resp: Response| {
        let key = req.headers().get(KEY_HEADER).and_then(|v| v.to_str().ok()).map(str::to_owned);
        seen.upgrades.lock().unwrap().push((req.uri().to_string(), key));
        Ok(resp)
    };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, note).await else { return };
    for step in steps {
        let sent = match step {
            Step::Bin(b) => ws.send(Message::Binary(b.into())).await,
            Step::Text(t) => ws.send(Message::text(t)).await,
            Step::Ping(payload) => {
                let sent = ws.send(Message::Ping(payload.into())).await;
                if let Some(Ok(Message::Pong(p))) = ws.next().await {
                    if p.as_ref() == payload {
                        seen.pongs.fetch_add(1, Ordering::SeqCst);
                    }
                }
                sent
            }
            Step::Wait(ms) => {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                Ok(())
            }
            Step::Close => {
                let _ = ws.close(None).await;
                break;
            }
            Step::Drop => return,
        };
        if sent.is_err() {
            return;
        }
    }
    // Held open until the client goes away.
    while let Some(Ok(_)) = ws.next().await {}
}

// ---------- data ----------

fn lvl(price: i64, qty: i64) -> RawLevel {
    RawLevel { price, qty }
}

fn diff_spec(first: i64, last: i64, bids: Vec<RawLevel>, asks: Vec<RawLevel>) -> DepthSpec {
    DepthSpec { first, last, bids, asks, ..DepthSpec::small() }
}

/// A diff `first..=last` that sets one bid level.
fn diff(first: i64, last: i64) -> Step {
    Step::Bin(diff_spec(first, last, vec![lvl(8_765_400, first * 1_000)], Vec::new()).encode_diff(&Ext::V0))
}

/// REST depth snapshot around the fixtures' prices.
fn snap(id: u64) -> (u16, String) {
    let body = format!(
        r#"{{"lastUpdateId":{id},"bids":[["87654.31","0.00125000"],["87654.30","0.41000000"]],"asks":[["87654.32","0.00100000"],["87654.40","1.00000000"]]}}"#
    );
    (200, body)
}

fn cfg() -> ConnectorConfig {
    ConnectorConfig {
        initial_backoff: Duration::from_millis(10),
        max_backoff: Duration::from_millis(50),
        http_timeout: Duration::from_secs(5),
        ..ConnectorConfig::default()
    }
}

fn btc() -> InstrumentId {
    InstrumentId::new(VenueId::new("binance_spot").unwrap(), "BTCUSDT", Kind::Spot).unwrap()
}

// ---------- the feed on its own ----------

struct Run {
    books: broadcast::Receiver<Orderbook>,
    trades: broadcast::Receiver<Trade>,
    side: mpsc::Receiver<MdEvent>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn run_feed(mock: &Mock, source: SbeSource, cfg: ConnectorConfig, touch: bool) -> Run {
    let (bus, _, _) = Bus::new();
    let (books, trades) = (bus.subscribe_orderbook(), bus.subscribe_trades());
    let (side, rx) = mpsc::channel(64);
    let feed = Feed {
        source,
        id: btc(),
        rest: mock.rest.clone(),
        http: reqwest::Client::new(),
        clock: Arc::new(ClockOffset::new()),
        cfg,
        touch,
        bus,
        side,
    };
    Run { books, trades, side: rx, task: tokio::spawn(feed.run()) }
}

async fn soon<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), f).await.unwrap_or_else(|_| panic!("no {what} within 5 s"))
}

async fn book(run: &mut Run) -> Orderbook {
    soon("book", run.books.recv()).await.unwrap()
}

/// The reason of the next gap on the side channel.
async fn gap(run: &mut Run) -> String {
    loop {
        if let MdPayload::Gap(g) = soon("gap", run.side.recv()).await.unwrap().payload {
            return g.reason;
        }
    }
}

// ---------- normal flow, through the connector ----------

async fn events(rx: &mut mpsc::Receiver<MdEvent>, n: usize) -> Vec<MdPayload> {
    let mut out = Vec::new();
    while out.len() < n {
        out.push(soon("event", rx.recv()).await.expect("feed closed").payload);
    }
    out
}

fn subscription() -> Subscription {
    Subscription { instruments: vec![btc()], streams: vec![Stream::Book, Stream::Bbo, Stream::Trades] }
}

#[tokio::test]
async fn should_publish_books_touches_and_trades_of_the_sbe_streams() {
    // The touch of the ticker is newer than the book's, so it gets through.
    let newer = BbaSpec {
        event_us: 1_766_390_400_200_000,
        update_id: 64_000_000_007,
        pe: -2,
        qe: -8,
        bid: lvl(8_765_429, 100),
        ask: lvl(8_765_434, 200),
        symbol: "BTCUSDT".into(),
    };
    let steps = vec![
        Step::Bin(DIFF_FRAME.to_vec()),
        Step::Bin(TRADES_FRAME.to_vec()),
        Step::Wait(50),
        Step::Bin(newer.encode(&Ext::V0)),
        Step::Ping(b"1766390400"),
    ];
    let mock = Mock::start(vec![Conn::Serve(steps)], vec![snap(BEFORE_DIFF)]).await;
    let md = LegacySpot::sbe_at(&ConnectorConfig { fast_bbo: true, ..cfg() }, mock.source(), mock.rest.clone());
    let mut rx = md.subscribe(subscription()).await.unwrap();

    // Snapshot: touch + book. Diff: touch + book. Two trades. The ticker touch.
    let got = events(&mut rx, 7).await;
    let books: Vec<_> = got.iter().filter_map(|p| if let MdPayload::Book(b) = p { Some(b) } else { None }).collect();
    assert_eq!(books.iter().map(|b| b.sequence.unwrap()).collect::<Vec<_>>(), [BEFORE_DIFF, 64_000_000_006]);
    assert_eq!(books[1].bids.iter().map(|l| l.price).collect::<Vec<_>>(), [dec!(87654.30)], "87654.31 removed");
    assert_eq!(
        books[1].asks.iter().map(|l| (l.price, l.size)).collect::<Vec<_>>(),
        [(dec!(87654.32), dec!(0.003)), (dec!(87654.33), dec!(0.876543)), (dec!(87654.40), dec!(1))]
    );
    let trades: Vec<_> = got.iter().filter_map(|p| if let MdPayload::Trade(t) = p { Some(t.trade_id.clone()) } else { None }).collect();
    assert_eq!(trades, ["5123456789", "5123456790"]);
    let touches: Vec<_> = got.iter().filter_map(|p| if let MdPayload::Bbo(b) = p { Some(b.bid) } else { None }).collect();
    assert_eq!(touches, [dec!(87654.31), dec!(87654.30), dec!(87654.29)]);

    soon("pong", async {
        while mock.seen.pongs.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let upgrades = mock.seen.upgrades.lock().unwrap().clone();
    assert_eq!(upgrades, [("/stream?streams=btcusdt@trade/btcusdt@depth/btcusdt@bestBidAsk".to_string(), Some(KEY.to_string()))]);
    assert_eq!((mock.connections(), mock.snapshots()), (1, 1));
}

#[tokio::test]
async fn should_take_the_best_bid_ask_stream_only_for_the_fast_touch() {
    let mock = Mock::start(vec![Conn::Serve(vec![Step::Bin(BBA_FRAME.to_vec()), diff(1, 2)])], vec![snap(1)]).await;
    let mut run = run_feed(&mock, mock.source(), cfg(), false);
    assert_eq!((book(&mut run).await.sequence, book(&mut run).await.sequence), (1, 2));
    assert_eq!(mock.seen.upgrades.lock().unwrap()[0].0, "/stream?streams=btcusdt@trade/btcusdt@depth");
    assert!(run.side.try_recv().is_err(), "a touch nobody asked for");
}

// ---------- the same book as from JSON ----------

type Seen2 = (Vec<(Vec<Level>, Vec<Level>, u64)>, Vec<(String, String, String, String, i64)>);

async fn collect(books: &mut broadcast::Receiver<Orderbook>, trades: &mut broadcast::Receiver<Trade>, n: (usize, usize)) -> Seen2 {
    let (mut b, mut t) = (Vec::new(), Vec::new());
    while b.len() < n.0 {
        let book = soon("book", books.recv()).await.unwrap();
        b.push((book.bids, book.asks, book.sequence));
    }
    while t.len() < n.1 {
        let x = soon("trade", trades.recv()).await.unwrap();
        t.push((x.trade_id, format!("{:?}", x.side), x.price.to_string(), x.size.to_string(), x.timestamp.timestamp_millis()));
    }
    (b, t)
}

/// 40 diffs around the snapshot: two before it, one across it, then a chain that sets, changes and removes levels.
fn scenario() -> Vec<DepthSpec> {
    let mut out = vec![
        diff_spec(90, 94, vec![lvl(8_765_431, 1)], Vec::new()),
        diff_spec(95, 100, Vec::new(), vec![lvl(8_765_432, 1)]),
        diff_spec(101, 103, vec![lvl(8_765_429, 7_000)], vec![lvl(8_765_440, 9_000)]),
    ];
    let mut first = 104;
    for i in 0..37_i64 {
        let size = if i % 5 == 0 { 0 } else { 1_000 + i * 137 };
        let bids = vec![lvl(8_765_431 - i % 7, size), lvl(8_765_000 - i, 500)];
        let asks = vec![lvl(8_765_432 + i % 9, if i % 4 == 0 { 0 } else { 2_000 + i })];
        out.push(diff_spec(first, first + i % 3, bids, asks));
        first += i % 3 + 1;
    }
    out
}

#[tokio::test]
async fn should_build_the_same_book_from_sbe_as_from_json() {
    let trade = TradesSpec {
        event_us: 1_766_390_400_123_000,
        transact_us: 1_766_390_400_123_000,
        pe: -2,
        qe: -5,
        trades: vec![crate::platform::connectors::binance_sbe::RawTrade { id: 7, price: 8_765_432, qty: 150, is_buyer_maker: true }],
        symbol: "BTCUSDT".into(),
    };
    let diffs = scenario();
    // The snapshot, the bridging diff and the 37 after it.
    let n = (39, 1);

    let mut json: Vec<Step> = diffs.iter().map(|d| Step::Text(d.spot_json())).collect();
    json.push(Step::Text(trade.json(0)));
    let mock = Mock::start(vec![Conn::Serve(json)], vec![snap(100)]).await;
    let (bus, _, _) = Bus::new();
    let (mut books, mut trades) = (bus.subscribe_orderbook(), bus.subscribe_trades());
    let (ws, depth) = (mock.ws.trim_end_matches("?streams=").to_string(), format!("{}/depth", mock.rest));
    let budget = VenueBudget::isolated();
    let feed = tokio::spawn(async move { crate::market_data::binance::run_once(&bus, "BTCUSDT", &ws, &depth, &budget).await });
    let from_json = collect(&mut books, &mut trades, n).await;
    feed.abort();

    let mut sbe: Vec<Step> = diffs.iter().map(|d| Step::Bin(d.encode_diff(&Ext::V0))).collect();
    sbe.push(Step::Bin(trade.encode(&Ext::V0)));
    let mock = Mock::start(vec![Conn::Serve(sbe)], vec![snap(100)]).await;
    let mut run = run_feed(&mock, mock.source(), cfg(), false);
    let from_sbe = collect(&mut run.books, &mut run.trades, n).await;

    assert_eq!(from_sbe.0.len(), from_json.0.len());
    for (i, (s, j)) in from_sbe.0.iter().zip(&from_json.0).enumerate() {
        assert_eq!(s, j, "book {i}");
    }
    assert_eq!(from_sbe.1, from_json.1);
    assert!(from_sbe.0.last().unwrap().0.len() > 30, "the scenario built a book");
}

// ---------- losing the session ----------

#[tokio::test]
async fn should_report_a_hole_in_the_update_ids_and_start_over() {
    let first = vec![diff(101, 105), Step::Wait(30), diff(110, 112)];
    let second = vec![diff(201, 202)];
    let mock = Mock::start(vec![Conn::Serve(first), Conn::Serve(second)], vec![snap(100), snap(200)]).await;
    let md = LegacySpot::sbe_at(&cfg(), mock.source(), mock.rest.clone());
    let mut rx = md.subscribe(subscription()).await.unwrap();

    // Snapshot and diff (touch + book each), one gap per stream, then the new session's snapshot and diff.
    let got = events(&mut rx, 11).await;
    let kinds: Vec<String> = got
        .iter()
        .map(|p| match p {
            MdPayload::Book(b) => format!("book {}", b.sequence.unwrap()),
            MdPayload::Bbo(_) => "bbo".into(),
            MdPayload::Gap(g) => {
                assert!(g.reason.contains("sequence gap") && g.reason.contains("110"), "{}", g.reason);
                format!("gap {}", g.stream)
            }
            other => panic!("{other:?}"),
        })
        .collect();
    let want = ["bbo", "book 100", "bbo", "book 105", "gap book", "gap bbo", "gap trades", "bbo", "book 200", "bbo", "book 202"];
    assert_eq!(kinds, want);
    assert_eq!(mock.connections(), 2);
}

#[tokio::test]
async fn should_reconnect_after_every_kind_of_disconnect() {
    let shutdown = r#"{"e":"serverShutdown","E":1770123456789,"T":1770124000000}"#;
    let endings = [
        (Step::Drop, "read:"),
        (Step::Close, "closed:"),
        (Step::Text(shutdown.into()), "shutdown"),
        (Step::Text(format!(r#"{{"stream":"x","data":{shutdown}}}"#)), "shutdown"),
    ];
    for (ending, reason) in endings {
        let first = vec![diff(101, 102), ending];
        let mock = Mock::start(vec![Conn::Serve(first), Conn::Serve(vec![diff(301, 302)])], vec![snap(100), snap(300)]).await;
        let mut run = run_feed(&mock, mock.source(), cfg(), false);
        assert_eq!((book(&mut run).await.sequence, book(&mut run).await.sequence), (100, 102), "{reason}");
        let got = gap(&mut run).await;
        assert!(got.starts_with("reconnect: ") && got.contains(reason), "{reason}: {got}");
        assert_eq!((book(&mut run).await.sequence, book(&mut run).await.sequence), (300, 302), "{reason}");
        assert_eq!(mock.connections(), 2, "{reason}");
    }
}

#[tokio::test]
async fn should_reconnect_a_silent_socket() {
    let mock = Mock::start(vec![Conn::Serve(Vec::new())], vec![snap(100)]).await;
    let mut run = run_feed(&mock, mock.source(), ConnectorConfig { stale_after: Duration::from_millis(150), ..cfg() }, false);
    assert!(gap(&mut run).await.contains("stale"));
    soon("second connection", async {
        while mock.connections() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

// ---------- bad input ----------

#[tokio::test]
async fn should_skip_malformed_frames_and_keep_the_socket() {
    let mut unknown = DIFF_FRAME.to_vec();
    unknown[2] = 0x7f;
    let steps = vec![
        Step::Bin(Vec::new()),
        Step::Bin(vec![1, 2, 3]),
        Step::Bin(DIFF_FRAME[..40].to_vec()),
        Step::Bin(unknown),
        Step::Text("not json".into()),
        Step::Text(r#"{"result":null,"id":1}"#.into()),
        Step::Bin(DIFF_FRAME.to_vec()),
    ];
    let mock = Mock::start(vec![Conn::Serve(steps)], vec![snap(BEFORE_DIFF)]).await;
    let mut run = run_feed(&mock, mock.source(), cfg(), false);
    assert_eq!(book(&mut run).await.sequence, BEFORE_DIFF);
    assert_eq!(book(&mut run).await.sequence, 64_000_000_006);
    assert_eq!(mock.connections(), 1);
}

#[tokio::test]
async fn should_ask_for_another_snapshot_when_the_first_is_older_than_the_stream() {
    let steps = vec![diff(150, 152), Step::Wait(200), diff(153, 154)];
    let mock = Mock::start(vec![Conn::Serve(steps)], vec![snap(100), snap(151)]).await;
    let mut run = run_feed(&mock, mock.source(), cfg(), false);
    let mut ids = Vec::new();
    while ids.last() != Some(&154) {
        ids.push(book(&mut run).await.sequence);
    }
    assert_eq!(ids, [100, 152, 154]);
    assert_eq!((mock.connections(), mock.snapshots()), (1, 2), "on the same socket");
}

// ---------- the venue's hold ----------

#[tokio::test]
async fn should_send_nothing_to_a_venue_that_refused_the_upgrade() {
    for status in [429, 418] {
        let mock = Mock::start(vec![Conn::Refuse(status), Conn::Serve(Vec::new())], vec![snap(100)]).await;
        let source = mock.source();
        let budget = source.budget.clone();
        let started = Instant::now();
        let mut run = run_feed(&mock, source, cfg(), false);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(mock.connections(), 1, "{status}: the backoff alone would have retried");
        assert!(budget.poll(weight::TIME).is_err(), "{status}: the refusal counts for every caller");
        assert_eq!(book(&mut run).await.sequence, 100);
        assert!(started.elapsed() >= Duration::from_secs(1), "{status}: Retry-After");
        assert_eq!(mock.connections(), 2);
        assert!(run.side.try_recv().is_err(), "nothing was delivered, so nothing was lost");
    }
}

#[tokio::test]
async fn should_keep_the_socket_and_ask_no_snapshot_while_the_venue_holds() {
    for status in [429, 418] {
        let mut steps = Vec::new();
        for id in 101..180 {
            steps.push(diff(id, id));
            steps.push(Step::Wait(20));
        }
        let mock = Mock::start(vec![Conn::Serve(steps)], vec![(status, String::new()), snap(100)]).await;
        let started = Instant::now();
        let source = mock.source();
        let budget = source.budget.clone();
        let mut run = run_feed(&mock, source, cfg(), false);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(mock.snapshots(), 1, "{status}");
        assert!(budget.poll(weight::TIME).is_err(), "{status}: the refusal counts for every caller");
        let first = book(&mut run).await.sequence;
        assert!(started.elapsed() >= Duration::from_secs(1), "{status}: Retry-After");
        assert!(first > 120, "the diffs buffered during the hold were replayed on the snapshot: {first}");
        assert_eq!(book(&mut run).await.sequence, first + 1);
        assert_eq!((mock.connections(), mock.snapshots()), (1, 2), "{status}");
    }
}

#[tokio::test]
async fn should_ask_no_snapshot_while_the_budget_is_spent() {
    let mock = Mock::start(vec![Conn::Serve(vec![Step::Bin(TRADES_FRAME.to_vec()), diff(101, 102)])], vec![snap(100)]).await;
    let source = mock.source();
    while source.budget.live(weight::SPOT_DEPTH_1000).is_ok() {}
    let mut run = run_feed(&mock, source, cfg(), false);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!((mock.connections(), mock.snapshots()), (1, 0));
    assert!(run.books.try_recv().is_err() && run.trades.try_recv().is_ok(), "the socket goes on");
}

#[tokio::test]
async fn should_pay_for_every_snapshot() {
    // The first one is older than the stream, so a second is asked for.
    let mock = Mock::start(vec![Conn::Serve(vec![diff(150, 152)])], vec![snap(100), snap(151)]).await;
    let source = mock.source();
    let budget = source.budget.clone();
    let mut run = run_feed(&mock, source, cfg(), false);
    while book(&mut run).await.sequence != 152 {}
    assert_eq!((mock.snapshots(), budget.spent()), (2, 100));
}

#[test]
fn should_use_the_spot_budget_of_the_process() {
    let source = SbeSource::live(ApiKey::read(|_| Some(KEY.into())).unwrap());
    assert!(Arc::ptr_eq(&source.budget, &rest_budget::spot()));
}

// ---------- the key ----------

#[test]
fn should_read_the_key_only_from_its_variable_and_never_print_it() {
    let asked = Mutex::new(Vec::new());
    let key = ApiKey::read(|name| {
        asked.lock().unwrap().push(name.to_string());
        Some(format!("  {KEY}  "))
    })
    .unwrap();
    assert_eq!(*asked.lock().unwrap(), ["BINANCE_SBE_API_KEY"]);
    assert_eq!(key.0.as_bytes(), KEY.as_bytes());
    assert!(key.0.is_sensitive());
    assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
    let e = ApiKey::read(|_| None).unwrap_err();
    assert!(matches!(&e, BotError::ConfigError(m) if m.contains(KEY_ENV) && m.contains("json")), "{e}");
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// At `trace`, with the `log` records of the libraries bridged in as the binaries have it.
#[tokio::test]
async fn should_keep_the_key_out_of_a_trace_log() {
    use tracing_subscriber::util::SubscriberInitExt;
    // Installs the bridge from `log`, which tungstenite writes to; the capture below is this thread's.
    let _ = tracing_subscriber::registry().try_init();
    let log = Log::default();
    let writer = log.clone();
    let capture = tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_writer(move || writer.clone()).finish();
    let _guard = tracing::subscriber::set_default(capture);

    let mock = Mock::start(vec![Conn::Serve(Vec::new())], vec![snap(100)]).await;
    // The control: an ordinary handshake is traced with its headers, so the capture would see the key.
    let mut plain = format!("{}control", mock.ws).into_client_request().unwrap();
    plain.headers_mut().insert("x-control", HeaderValue::from_static("marker-header-value"));
    drop(tokio_tungstenite::connect_async(plain).await.unwrap());
    assert!(log.text().contains("marker-header-value"), "tungstenite no longer logs the request: {}", log.text());

    let mut run = run_feed(&mock, mock.source(), cfg(), false);
    assert_eq!(book(&mut run).await.sequence, 100);
    assert_eq!(mock.seen.upgrades.lock().unwrap().last().unwrap().1.as_deref(), Some(KEY), "the key was sent");
    let text = log.text();
    assert!(text.contains("sbe socket connected"), "{text}");
    assert!(!text.contains(KEY), "the API key is in the log");
}
