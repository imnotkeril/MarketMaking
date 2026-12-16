//! LAT-06: Binance WebSocket API order client against a local mock server.
//!
//! The mock listens on 127.0.0.1 only; no Binance endpoint (not even testnet)
//! is contacted. Keys are throwaway Ed25519 keys generated per test.
//!
//! Covered: logon signature, pipelining with out-of-order answers, reconnect
//! (re-logon, resubscribe, missed fills via `myTrades`), lost ack (no answer /
//! socket drop), duplicates (answers, fills, client order ids), 429 and 418,
//! and every `order.cancelReplace` outcome.
#![cfg(feature = "live")]
#![allow(
    clippy::too_many_lines,
    clippy::missing_panics_doc,
    clippy::needless_pass_by_value, // json! helpers read their argument
    clippy::many_single_char_names
)]

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair as _, UnparsedPublicKey, ED25519};
use rust_decimal::Decimal;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

use shared_core::types::{Fill, Orderbook, Side, Trade};
use shared_core::venues::live::binance::ws_api::{
    BinanceWsApiClient, ReplaceMode, ReplaceOutcome, Signer, WsApiConfig, WsApiError,
};
use shared_core::venues::live::signing::hmac_sha256_hex;
use shared_core::venues::VenueClient;

const SYMBOL: &str = "ETHUSDC";

// ---------------------------------------------------------------------------
// Mock venue
// ---------------------------------------------------------------------------

enum MockKey {
    Ed25519(Vec<u8>),
    Hmac(Vec<u8>),
}

#[derive(Default)]
struct MockState {
    key: Option<MockKey>,
    logons: u32,
    subscribes: u32,
    connections: u32,
    /// `(method, params)` in arrival order.
    requests: Vec<(String, Value)>,
    orders: BTreeMap<i64, Value>,
    client_ids: HashSet<String>,
    next_order_id: i64,
    /// `myTrades` rows.
    trades: Vec<Value>,
    /// Methods whose next answer is swallowed (lost ack).
    drop_next: HashSet<String>,
    /// Send the next answer twice.
    dup_next: bool,
    /// Answer the next `order.place` with 429 / 418 (retryAfter epoch ms).
    rate_limit_next: Option<i64>,
    ban_next: Option<i64>,
    /// Next new order (place or replace) fails as "would match".
    new_order_fails: bool,
    /// Buffer this many answers, then send them in reverse order.
    hold: usize,
    held: Vec<String>,
}

impl MockState {
    fn count(&self, method: &str) -> usize {
        self.requests.iter().filter(|(m, _)| m == method).count()
    }
}

#[derive(Clone)]
struct Mock {
    addr: SocketAddr,
    st: Arc<Mutex<MockState>>,
    push_tx: broadcast::Sender<String>,
    kick_tx: broadcast::Sender<()>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn ok(id: &Value, result: Value) -> String {
    json!({"id": id, "status": 200, "result": result, "rateLimits": []}).to_string()
}

fn err(id: &Value, status: u16, code: i64, msg: &str, data: Option<Value>) -> String {
    let mut e = json!({"code": code, "msg": msg});
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({"id": id, "status": status, "error": e}).to_string()
}

fn event(ev: Value) -> String {
    json!({"subscriptionId": 0, "event": ev}).to_string()
}

fn exec_report(order: &Value, x: &str, status: &str, fill: Option<(&str, &str, i64)>) -> String {
    let (l, price, t) = fill.unwrap_or(("0", "0", -1));
    event(json!({
        "e": "executionReport", "E": now_ms(), "s": SYMBOL,
        "c": order["clientOrderId"], "S": order["side"], "o": "LIMIT_MAKER",
        "q": order["origQty"], "p": order["price"], "x": x, "X": status,
        "i": order["orderId"], "l": l, "L": price, "n": "0", "t": t, "T": now_ms()
    }))
}

/// Independent re-implementation of the Binance payload rule.
fn payload(params: &Value) -> String {
    let obj = params.as_object().expect("params object");
    let mut keys: Vec<&String> = obj.keys().filter(|k| *k != "signature").collect();
    keys.sort();
    keys.iter()
        .map(|k| {
            let v = &obj[k.as_str()];
            let s = v.as_str().map_or_else(|| v.to_string(), str::to_string);
            format!("{k}={s}")
        })
        .collect::<Vec<_>>()
        .join("&")
}

impl Mock {
    async fn start(key: MockKey) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::new(Mutex::new(MockState { key: Some(key), next_order_id: 1000, ..Default::default() }));
        let (push_tx, _) = broadcast::channel(256);
        let (kick_tx, _) = broadcast::channel(4);
        let mock = Self { addr, st, push_tx, kick_tx };
        let m = mock.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let m = m.clone();
                tokio::spawn(async move {
                    if let Ok(ws) = tokio_tungstenite::accept_async(tcp).await {
                        m.serve(ws).await;
                    }
                });
            }
        });
        mock
    }

    fn url(&self) -> String {
        format!("ws://{}/ws-api/v3", self.addr)
    }

    fn st(&self) -> std::sync::MutexGuard<'_, MockState> {
        self.st.lock().unwrap()
    }

    /// Drops the current connection abruptly (no close frame).
    fn kick(&self) {
        let _ = self.kick_tx.send(());
    }

    /// Records a trade on `order_id` and pushes its `executionReport` (if a
    /// subscribed connection exists).
    fn fill(&self, order_id: i64, qty: &str, price: &str, trade_id: i64, push: bool) {
        let order = {
            let mut st = self.st();
            let order = st.orders.get(&order_id).cloned().expect("order");
            st.trades.push(json!({
                "symbol": SYMBOL, "id": trade_id, "orderId": order_id, "price": price, "qty": qty,
                "commission": "0", "commissionAsset": "USDC", "time": now_ms(),
                "isBuyer": order["side"] == "BUY", "isMaker": true
            }));
            order
        };
        if push {
            let _ = self.push_tx.send(exec_report(&order, "TRADE", "PARTIALLY_FILLED", Some((qty, price, trade_id))));
        }
    }

    async fn serve(&self, ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) {
        self.st().connections += 1;
        let mut push_rx = self.push_tx.subscribe();
        let mut kick_rx = self.kick_tx.subscribe();
        let (mut w, mut r) = ws.split();
        let mut logged_on = false;
        let mut subscribed = false;
        loop {
            tokio::select! {
                m = r.next() => match m {
                    Some(Ok(Message::Text(t))) => {
                        let frames = self.handle(t.as_str(), &mut logged_on, &mut subscribed);
                        for f in frames {
                            if w.send(Message::text(f)).await.is_err() { return; }
                        }
                    }
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                    Some(Ok(_)) => {}
                },
                p = push_rx.recv() => {
                    if let Ok(f) = p {
                        if subscribed && w.send(Message::text(f)).await.is_err() { return; }
                    }
                },
                _ = kick_rx.recv() => return,
            }
        }
    }

    fn verify(st: &MockState, params: &Value) -> bool {
        let Some(sig) = params.get("signature").and_then(Value::as_str) else { return false };
        if params.get("timestamp").and_then(Value::as_i64).is_none() || params.get("apiKey").is_none() {
            return false;
        }
        let p = payload(params);
        match st.key.as_ref().expect("key") {
            MockKey::Ed25519(pk) => BASE64
                .decode(sig)
                .is_ok_and(|s| UnparsedPublicKey::new(&ED25519, pk).verify(p.as_bytes(), &s).is_ok()),
            MockKey::Hmac(secret) => hmac_sha256_hex(secret, &p) == sig,
        }
    }

    /// Returns the frames to send back: answers (maybe held/dropped/doubled)
    /// and events.
    fn handle(&self, text: &str, logged_on: &mut bool, subscribed: &mut bool) -> Vec<String> {
        let req: Value = serde_json::from_str(text).expect("json request");
        let id = req["id"].clone();
        let method = req["method"].as_str().unwrap_or("").to_string();
        let params = req["params"].clone();
        let mut st = self.st();
        st.requests.push((method.clone(), params.clone()));
        let mut events = Vec::new();

        let answer = match method.as_str() {
            "session.logon" => {
                if Self::verify(&st, &params) {
                    st.logons += 1;
                    *logged_on = true;
                    ok(&id, json!({"apiKey": params["apiKey"], "authorizedSince": now_ms(), "serverTime": now_ms()}))
                } else {
                    err(&id, 401, -1022, "Signature for this request is not valid.", None)
                }
            }
            "userDataStream.subscribe.signature" => {
                if Self::verify(&st, &params) {
                    st.subscribes += 1;
                    *subscribed = true;
                    ok(&id, json!({"subscriptionId": 0}))
                } else {
                    err(&id, 401, -1022, "Signature for this request is not valid.", None)
                }
            }
            _ if params.get("timestamp").is_none() || !(*logged_on || Self::verify(&st, &params)) => {
                err(&id, 401, -1022, "Signature for this request is not valid.", None)
            }
            "order.place" => {
                if let Some(ra) = st.rate_limit_next.take() {
                    err(&id, 429, -1015, "Too many new orders.", Some(json!({"retryAfter": ra})))
                } else if let Some(ra) = st.ban_next.take() {
                    err(&id, 418, -1003, "Way too much request weight used; IP banned.", Some(json!({"serverTime": now_ms(), "retryAfter": ra})))
                } else {
                    match Self::new_order(&mut st, &params) {
                        Ok(order) => {
                            events.push(exec_report(&order, "NEW", "NEW", None));
                            ok(&id, json!({"symbol": SYMBOL, "orderId": order["orderId"], "orderListId": -1,
                                "clientOrderId": order["clientOrderId"], "transactTime": now_ms()}))
                        }
                        Err((code, msg)) => err(&id, 400, code, msg, None),
                    }
                }
            }
            "order.cancel" => {
                let oid = params["orderId"].as_i64().expect("numeric orderId");
                match st.orders.remove(&oid) {
                    Some(mut o) => {
                        o["status"] = json!("CANCELED");
                        events.push(exec_report(&o, "CANCELED", "CANCELED", None));
                        ok(&id, o)
                    }
                    None => err(&id, 400, -2011, "Unknown order sent.", None),
                }
            }
            "order.cancelReplace" => Self::replace(&mut st, &id, &params, &mut events),
            "openOrders.status" => ok(&id, Value::Array(st.orders.values().cloned().collect())),
            "openOrders.cancelAll" => {
                if st.orders.is_empty() {
                    err(&id, 400, -2011, "Unknown order sent.", None)
                } else {
                    let all: Vec<Value> = std::mem::take(&mut st.orders).into_values().collect();
                    ok(&id, Value::Array(all))
                }
            }
            "myTrades" => {
                let from = params["fromId"].as_i64().unwrap_or(0);
                ok(&id, Value::Array(st.trades.iter().filter(|t| t["id"].as_i64().unwrap() >= from).cloned().collect()))
            }
            _ => err(&id, 400, -1100, "unknown method", None),
        };

        let mut out = events;
        if st.drop_next.remove(&method) {
            return out;
        }
        if st.dup_next {
            st.dup_next = false;
            out.push(answer.clone());
        }
        if st.hold > 0 {
            st.held.push(answer);
            if st.held.len() == st.hold {
                st.hold = 0;
                let mut held = std::mem::take(&mut st.held);
                held.reverse();
                out.extend(held);
            }
            return out;
        }
        out.push(answer);
        out
    }

    fn new_order(st: &mut MockState, p: &Value) -> Result<Value, (i64, &'static str)> {
        if st.new_order_fails {
            st.new_order_fails = false;
            return Err((-2010, "Order would immediately match and take."));
        }
        let cid = p["newClientOrderId"].as_str().unwrap_or("").to_string();
        if !st.client_ids.insert(cid.clone()) {
            return Err((-2010, "Duplicate order sent."));
        }
        assert_eq!(p["type"], "LIMIT_MAKER");
        st.next_order_id += 1;
        let order = json!({
            "symbol": SYMBOL, "orderId": st.next_order_id, "clientOrderId": cid,
            "price": p["price"], "origQty": p["quantity"], "executedQty": "0", "status": "NEW",
            "type": "LIMIT_MAKER", "side": p["side"], "time": now_ms()
        });
        st.orders.insert(st.next_order_id, order.clone());
        Ok(order)
    }

    fn replace(st: &mut MockState, id: &Value, p: &Value, events: &mut Vec<String>) -> String {
        let stop_on_failure = p["cancelReplaceMode"] == "STOP_ON_FAILURE";
        let oid = p["cancelOrderId"].as_i64().expect("numeric cancelOrderId");
        let (cancel_result, cancel_resp) = match st.orders.remove(&oid) {
            Some(mut o) => {
                o["status"] = json!("CANCELED");
                events.push(exec_report(&o, "CANCELED", "CANCELED", None));
                ("SUCCESS", o)
            }
            None => ("FAILURE", json!({"code": -2011, "msg": "Unknown order sent."})),
        };
        let (new_result, new_resp) = if cancel_result == "FAILURE" && stop_on_failure {
            ("NOT_ATTEMPTED", Value::Null)
        } else {
            match Self::new_order(st, p) {
                Ok(o) => {
                    events.push(exec_report(&o, "NEW", "NEW", None));
                    ("SUCCESS", json!({"symbol": SYMBOL, "orderId": o["orderId"], "clientOrderId": o["clientOrderId"]}))
                }
                Err((code, msg)) => ("FAILURE", json!({"code": code, "msg": msg})),
            }
        };
        let body = json!({"cancelResult": cancel_result, "newOrderResult": new_result,
            "cancelResponse": cancel_resp, "newOrderResponse": new_resp});
        match (cancel_result, new_result) {
            ("SUCCESS", "SUCCESS") => ok(id, body),
            ("FAILURE", "NOT_ATTEMPTED" | "FAILURE") => {
                err(id, 400, -2022, "Order cancel-replace failed.", Some(body))
            }
            _ => err(id, 409, -2021, "Order cancel-replace partially failed.", Some(body)),
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn ed25519_pair() -> (Signer, Vec<u8>) {
    let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("keygen");
    let kp = Ed25519KeyPair::from_pkcs8(doc.as_ref()).expect("pkcs8");
    let pk = kp.public_key().as_ref().to_vec();
    (Signer::ed25519_from_pkcs8_der(doc.as_ref()).expect("signer"), pk)
}

fn test_cfg(url: String, signer: Signer) -> WsApiConfig {
    let mut c = WsApiConfig::new(url, "test-api-key", signer, SYMBOL);
    c.request_timeout = Duration::from_millis(500);
    c.handshake_timeout = Duration::from_secs(2);
    c.reconnect_min = Duration::from_millis(100);
    c.reconnect_max = Duration::from_millis(400);
    c
}

async fn setup() -> (Mock, BinanceWsApiClient) {
    let (signer, pk) = ed25519_pair();
    let mock = Mock::start(MockKey::Ed25519(pk)).await;
    let client = client_for(&mock, signer);
    assert!(client.session().wait_ready(Duration::from_secs(3)).await, "client never got ready");
    (mock, client)
}

fn client_for(mock: &Mock, signer: Signer) -> BinanceWsApiClient {
    let (_ob_tx, ob_rx) = broadcast::channel::<Orderbook>(4);
    let (_tr_tx, tr_rx) = broadcast::channel::<Trade>(4);
    BinanceWsApiClient::new(test_cfg(mock.url(), signer), &ob_rx, &tr_rx)
}

fn d(s: &str) -> Decimal {
    s.parse().unwrap()
}

async fn place(c: &BinanceWsApiClient, side: Side, price: &str) -> Result<String, WsApiError> {
    c.place(uuid::Uuid::new_v4(), side, d("0.1"), d(price), true).await
}

async fn next_fill(rx: &mut broadcast::Receiver<Fill>) -> Option<Fill> {
    tokio::time::timeout(Duration::from_millis(700), rx.recv()).await.ok().and_then(Result::ok)
}

async fn wait_generation(c: &BinanceWsApiClient, g: u64) {
    for _ in 0..100 {
        if c.session().generation() >= g && c.session().is_ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no reconnect to generation {g}");
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn logon_place_cancel_and_open_orders() {
    let (mock, c) = setup().await;
    {
        let st = mock.st();
        assert_eq!((st.logons, st.subscribes), (1, 1));
    }
    let id = place(&c, Side::Buy, "2000.5").await.expect("place");
    let open = c.get_open_orders().await.expect("open");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].order_id, id);
    assert_eq!(open[0].price, d("2000.5"));

    // After logon, requests carry a timestamp but no signature.
    {
        let st = mock.st();
        let (_, p) = st.requests.iter().find(|(m, _)| m == "order.place").expect("sent");
        assert!(p.get("signature").is_none() && p.get("timestamp").is_some());
        assert_eq!(p["type"], "LIMIT_MAKER");
    }
    c.cancel_order(&id).await.expect("cancel");
    assert!(matches!(
        c.cancel_order(&id).await,
        Err(shared_core::types::BotError::OrderNotFound { .. })
    ));
    assert!(place(&c, Side::Sell, "2001").await.is_ok());
    assert_eq!(c.cancel_all().await.expect("cancel all"), 1);
    assert_eq!(c.cancel_all().await.expect("nothing open"), 0);
    assert!(c.place_limit_order(uuid::Uuid::new_v4(), Side::Buy, d("1"), d("1"), false).await.is_err());
}

#[tokio::test]
async fn wrong_key_never_gets_ready() {
    let (_, registered_pk) = ed25519_pair();
    let (other_signer, _) = ed25519_pair();
    let mock = Mock::start(MockKey::Ed25519(registered_pk)).await;
    let c = client_for(&mock, other_signer);
    assert!(!c.session().wait_ready(Duration::from_millis(600)).await);
    assert_eq!(place(&c, Side::Buy, "1").await, Err(WsApiError::NotConnected));
    assert_eq!(mock.st().count("order.place"), 0);
    assert_eq!(mock.st().logons, 0);
}

#[tokio::test]
async fn hmac_signer_signs_every_request_and_streams_fills() {
    let secret = b"throwaway-test-secret".to_vec();
    let mock = Mock::start(MockKey::Hmac(secret.clone())).await;
    let c = client_for(&mock, Signer::hmac(&secret));
    assert!(c.session().wait_ready(Duration::from_secs(3)).await);
    let mut fills = c.subscribe_fills();
    let id: i64 = place(&c, Side::Sell, "10").await.expect("place").parse().unwrap();
    mock.fill(id, "0.1", "10", 1, true);
    let f = next_fill(&mut fills).await.expect("fill");
    assert_eq!((f.side, f.order_id.clone()), (Side::Sell, id.to_string()));
    let st = mock.st();
    assert_eq!((st.logons, st.subscribes), (0, 1), "HMAC keys cannot log on");
    let (_, p) = st.requests.iter().find(|(m, _)| m == "order.place").expect("sent");
    assert!(p.get("signature").is_some());
}

#[tokio::test]
async fn pipelined_requests_match_out_of_order_answers() {
    let (mock, c) = setup().await;
    mock.st().hold = 3;
    let ids: Vec<uuid::Uuid> = (0..3).map(|_| uuid::Uuid::new_v4()).collect();
    let (a, b, e) = tokio::join!(
        c.place(ids[0], Side::Buy, d("0.1"), d("100"), true),
        c.place(ids[1], Side::Buy, d("0.1"), d("101"), true),
        c.place(ids[2], Side::Sell, d("0.1"), d("102"), true),
    );
    let st = mock.st();
    // All three were on the wire before any answer came back (answers held),
    // arrived in send order, and each result maps to its own order.
    let sent: Vec<String> = st
        .requests
        .iter()
        .filter(|(m, _)| m == "order.place")
        .map(|(_, p)| p["newClientOrderId"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(sent, ids.iter().map(ToString::to_string).collect::<Vec<_>>());
    for (res, (cid, price)) in [a, b, e].into_iter().zip(ids.iter().zip(["100", "101", "102"])) {
        let oid: i64 = res.expect("placed").parse().unwrap();
        let o = &st.orders[&oid];
        assert_eq!((o["clientOrderId"].as_str().unwrap(), o["price"].as_str().unwrap()), (cid.to_string().as_str(), price));
    }
}

#[tokio::test]
async fn lost_ack_is_outcome_unknown_and_reconciles() {
    let (mock, c) = setup().await;
    mock.st().drop_next.insert("order.place".into());
    let res = place(&c, Side::Buy, "99").await;
    assert!(matches!(res, Err(WsApiError::OutcomeUnknown(_))), "{res:?}");
    // Not re-sent; the venue has it; reconciliation finds it.
    assert_eq!(mock.st().count("order.place"), 1);
    let open = c.open_orders().await.expect("open");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].price, d("99"));
    // A late answer for the dropped id would be ignored; the session still works.
    assert!(place(&c, Side::Buy, "98").await.is_ok());
}

#[tokio::test]
async fn socket_drop_with_request_in_flight_is_outcome_unknown() {
    let (mock, c) = setup().await;
    mock.st().drop_next.insert("order.place".into());
    let kicker = {
        let mock = mock.clone();
        tokio::spawn(async move {
            for _ in 0..50 {
                if mock.st().count("order.place") == 1 {
                    mock.kick();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    };
    let res = place(&c, Side::Buy, "97").await;
    kicker.await.unwrap();
    match res {
        Err(WsApiError::OutcomeUnknown(why)) => assert!(why.contains("connection lost"), "{why}"),
        other => panic!("expected OutcomeUnknown, got {other:?}"),
    }
}

#[tokio::test]
async fn reconnect_relogs_resubscribes_and_recovers_missed_fills() {
    let (mock, c) = setup().await;
    let mut fills = c.subscribe_fills();
    let oid: i64 = place(&c, Side::Buy, "50").await.expect("place").parse().unwrap();
    mock.fill(oid, "0.03", "50", 1, true);
    assert_eq!(next_fill(&mut fills).await.expect("fill 1").fill_id, "1");

    mock.kick();
    // Fill while the socket is down: no event reaches the client.
    mock.fill(oid, "0.02", "50", 2, false);
    // Requests while disconnected fail fast and are not queued.
    tokio::time::sleep(Duration::from_millis(20)).await;
    if !c.session().is_ready() {
        assert_eq!(place(&c, Side::Buy, "49").await, Err(WsApiError::NotConnected));
    }
    wait_generation(&c, 2).await;
    {
        let st = mock.st();
        assert_eq!((st.connections, st.logons, st.subscribes), (2, 2, 2));
    }
    // The missed fill arrives through the myTrades catch-up, exactly once.
    let f2 = next_fill(&mut fills).await.expect("missed fill recovered");
    assert_eq!((f2.fill_id.as_str(), f2.size), ("2", d("0.02")));
    assert_eq!(mock.st().requests.iter().filter(|(m, _)| m == "myTrades").map(|(_, p)| p["fromId"].as_i64()).next(), Some(Some(2)));
    // The venue repeating the same trade as an event changes nothing.
    let _ = mock.push_tx.send(exec_report(&mock.st().orders[&oid].clone(), "TRADE", "PARTIALLY_FILLED", Some(("0.02", "50", 2))));
    assert!(next_fill(&mut fills).await.is_none(), "duplicate fill emitted");
    // New connection works for orders and live fills.
    let oid2: i64 = place(&c, Side::Sell, "51").await.expect("place after reconnect").parse().unwrap();
    mock.fill(oid2, "0.1", "51", 3, true);
    assert_eq!(next_fill(&mut fills).await.expect("fill 3").fill_id, "3");
}

#[tokio::test]
async fn duplicates_are_harmless() {
    let (mock, c) = setup().await;
    let mut fills = c.subscribe_fills();

    // Duplicate answer for one id: the next request still gets its own answer.
    mock.st().dup_next = true;
    let a = place(&c, Side::Buy, "10").await.expect("a");
    let b = place(&c, Side::Buy, "11").await.expect("b");
    assert_ne!(a, b);
    assert_eq!(mock.st().orders[&b.parse::<i64>().unwrap()]["price"], "11");

    // Duplicate fill event: one fill.
    let oid: i64 = a.parse().unwrap();
    mock.fill(oid, "0.1", "10", 7, true);
    let _ = mock.push_tx.send(exec_report(&mock.st().orders[&oid].clone(), "TRADE", "FILLED", Some(("0.1", "10", 7))));
    assert!(next_fill(&mut fills).await.is_some());
    assert!(next_fill(&mut fills).await.is_none(), "duplicate fill emitted");

    // Duplicate client order id: the venue rejects, nothing new rests.
    let cid = uuid::Uuid::new_v4();
    c.place(cid, Side::Sell, d("0.1"), d("12"), true).await.expect("first");
    let dup = c.place(cid, Side::Sell, d("0.1"), d("12"), true).await;
    assert!(matches!(dup, Err(WsApiError::Rejected { code: -2010, .. })), "{dup:?}");
    assert_eq!(mock.st().orders.len(), 3);
}

#[tokio::test]
async fn rate_limit_429_blocks_orders_not_cancels() {
    let (mock, c) = setup().await;
    let until = now_ms() + 400;
    mock.st().rate_limit_next = Some(until);
    assert_eq!(place(&c, Side::Buy, "1").await, Err(WsApiError::RateLimited { retry_after_ms: until }));
    // Refused locally: the venue does not see the second order.
    assert_eq!(place(&c, Side::Buy, "1").await, Err(WsApiError::RateLimited { retry_after_ms: until }));
    assert_eq!(mock.st().count("order.place"), 1);
    // Cancels still go out (they reach the venue).
    let _ = c.cancel("12345").await;
    assert_eq!(mock.st().count("order.cancel"), 1);
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(place(&c, Side::Buy, "1").await.is_ok());
}

#[tokio::test]
async fn ban_418_blocks_everything_until_it_lifts() {
    let (mock, c) = setup().await;
    let until = now_ms() + 300;
    mock.st().ban_next = Some(until);
    assert_eq!(place(&c, Side::Buy, "1").await, Err(WsApiError::Banned { until_ms: until }));
    assert_eq!(c.cancel("1").await, Err(WsApiError::Banned { until_ms: until }));
    assert_eq!(mock.st().count("order.cancel"), 0);
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(place(&c, Side::Buy, "1").await.is_ok());
}

#[tokio::test]
async fn cancel_replace_every_outcome() {
    let (mock, c) = setup().await;
    let replace = |old: String, mode: ReplaceMode| {
        let c = &c;
        async move { c.cancel_replace(&old, uuid::Uuid::new_v4(), Side::Buy, d("0.1"), d("20"), mode).await }
    };
    // (mode, old order exists, new order fails) -> expected outcome kind.
    let cases = [
        (ReplaceMode::StopOnFailure, true, false, "Replaced"),
        (ReplaceMode::StopOnFailure, false, false, "UnchangedNotAttempted"),
        (ReplaceMode::StopOnFailure, true, true, "CancelledOnly"),
        (ReplaceMode::AllowFailure, true, false, "Replaced"),
        (ReplaceMode::AllowFailure, false, false, "NewOnly"),
        (ReplaceMode::AllowFailure, true, true, "CancelledOnly"),
        (ReplaceMode::AllowFailure, false, true, "UnchangedBothFailed"),
    ];
    for (mode, exists, new_fails, want) in cases {
        let _ = c.cancel_all().await;
        let old = if exists { place(&c, Side::Buy, "19").await.expect("old") } else { "999".to_string() };
        mock.st().new_order_fails = new_fails;
        let out = replace(old.clone(), mode).await.expect("replace answered");
        let resting: Vec<String> = mock.st().orders.keys().map(ToString::to_string).collect();
        let ctx = format!("{mode:?} exists={exists} new_fails={new_fails}: {out:?}, resting {resting:?}");
        match (want, &out) {
            ("Replaced", ReplaceOutcome::Replaced { new_order_id }) => {
                assert_eq!(resting, vec![new_order_id.clone()], "{ctx}");
            }
            ("NewOnly", ReplaceOutcome::NewOnly { new_order_id, cancel_error }) => {
                assert!(cancel_error.contains("-2011"), "{ctx}");
                assert_eq!(resting, vec![new_order_id.clone()], "{ctx}");
                assert!(out.old_may_rest());
            }
            ("CancelledOnly", ReplaceOutcome::CancelledOnly { new_error }) => {
                assert!(new_error.contains("-2010"), "{ctx}");
                assert!(resting.is_empty(), "{ctx}");
                assert!(!out.old_may_rest() && out.new_order_id().is_none());
            }
            ("UnchangedNotAttempted", ReplaceOutcome::Unchanged { new_error: None, .. })
            | ("UnchangedBothFailed", ReplaceOutcome::Unchanged { new_error: Some(_), .. }) => {
                assert!(resting.is_empty(), "{ctx}");
            }
            _ => panic!("expected {want}, {ctx}"),
        }
        assert_eq!(mock.st().new_order_fails, new_fails && mode == ReplaceMode::StopOnFailure && !exists, "{ctx}");
        mock.st().new_order_fails = false;
    }
    // A 429 trips the local gate: a replace is then refused without reaching the venue.
    mock.st().rate_limit_next = Some(now_ms() + 300);
    let _ = place(&c, Side::Buy, "1").await;
    let sent = mock.st().count("order.cancelReplace");
    assert!(matches!(replace("1".into(), ReplaceMode::StopOnFailure).await, Err(WsApiError::RateLimited { .. })));
    assert_eq!(mock.st().count("order.cancelReplace"), sent);
}
