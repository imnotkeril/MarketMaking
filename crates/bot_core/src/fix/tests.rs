//! Order client against the scripted in-memory acceptor: logon, fills,
//! rejects, cancels, cancel-replace, sequence gaps, disconnect/reconnect, and
//! the client's order state after each.

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::fees::Role;
use shared_core::market::{ExecKind, InstrumentId, Kind, OrderKind, OrderRequest, OrderStatus, Tif, VenueId};
use shared_core::types::Side;

use super::client::{ClientError, DisconnectCause, FixClientConfig, FixEvent, FixInstrument, FixOrderClient, Pending};
use super::gate::FixPermit;
use super::mock::{CancelScript, LogonScript, MockTransport, OrderScript};
use super::session::{EndReason, GapPolicy, SessionConfig, SessionState};
use super::signer::test_signers::TestSigner;
use super::transport::TransportError;

type Client = FixOrderClient<MockTransport>;

fn t(ms: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap() + TimeDelta::milliseconds(ms)
}

fn btc() -> InstrumentId {
    InstrumentId::new(VenueId::new("binance").unwrap(), "BTCUSDT", Kind::Spot).unwrap()
}

fn client_with(policy: GapPolicy) -> Client {
    let mut session = SessionConfig::binance("MMBOT01");
    session.gap_policy = policy;
    let cfg = FixClientConfig {
        session,
        instruments: vec![FixInstrument {
            id: btc(),
            symbol: "BTCUSDT".into(),
            base_asset: "BTC".into(),
            quote_asset: "USDT".into(),
        }],
        cancel_id_prefix: "xc".into(),
    };
    FixOrderClient::new(FixPermit::for_tests(), cfg, MockTransport::default(), Box::new(TestSigner::new("test-key")))
        .unwrap()
}

fn poll(c: &mut Client, ms: i64) -> Vec<FixEvent> {
    let mut ev = Vec::new();
    c.poll(t(ms), &mut ev);
    ev
}

fn logged_on(policy: GapPolicy) -> Client {
    let mut c = client_with(policy);
    c.connect(t(0)).unwrap();
    assert_eq!(poll(&mut c, 1), [FixEvent::LoggedOn]);
    c
}

fn limit(id: &str, side: Side, qty: Decimal, px: Decimal, tif: Tif) -> OrderRequest {
    OrderRequest {
        client_id: id.into(),
        instrument: btc(),
        side,
        qty,
        kind: OrderKind::Limit { price: px },
        tif,
        reduce_only: false,
    }
}

fn kinds(ev: &[FixEvent]) -> Vec<ExecKind> {
    ev.iter()
        .filter_map(|e| match e {
            FixEvent::Exec(x) => Some(x.kind.clone()),
            _ => None,
        })
        .collect()
}

fn no_violations(c: &mut Client) {
    let v = &c.transport_mut().acceptor.violations;
    assert!(v.is_empty(), "client protocol violations: {v:?}");
}

#[test]
fn logon_is_signed_over_the_documented_fields() {
    let mut c = client_with(GapPolicy::Reconnect);
    assert_eq!(c.place(limit("a", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(0)), Err(ClientError::NotLoggedOn));
    c.connect(t(0)).unwrap();
    assert_eq!(c.session().state(), SessionState::AwaitingLogon);
    assert_eq!(poll(&mut c, 5), [FixEvent::LoggedOn]);
    assert_eq!(c.session().server_uuid(), Some("mock-uuid"));
    let logon = c.transport_mut().acceptor.sent_by_client("A")[0].clone();
    assert_eq!(logon.get(553), Some("test-key"));
    assert_eq!(logon.get(108), Some("30"));
    assert_eq!(logon.get(25035), Some("1"));
    no_violations(&mut c);
}

#[test]
fn refused_and_silent_logons_end_the_attempt() {
    let mut c = client_with(GapPolicy::Reconnect);
    c.transport_mut().acceptor.logon = LogonScript::Refuse("Signature for this request is not valid.".into());
    c.connect(t(0)).unwrap();
    let ev = poll(&mut c, 1);
    assert_eq!(
        ev,
        [FixEvent::Disconnected { cause: DisconnectCause::Session(EndReason::LogonRefused), unknown: vec![] }]
    );
    assert!(!c.is_connected());
    c.transport_mut().acceptor.logon = LogonScript::Silent;
    c.connect(t(100)).unwrap();
    assert!(poll(&mut c, 5_000).is_empty());
    let ev = poll(&mut c, 10_100);
    assert!(matches!(&ev[..], [FixEvent::Disconnected { cause: DisconnectCause::Session(EndReason::LogonTimeout), .. }]));
    c.transport_mut().acceptor.refuse_connect = true;
    assert!(matches!(c.connect(t(20_000)), Err(ClientError::Transport(TransportError::Refused(_)))));
}

#[test]
fn post_only_ack_then_partial_and_full_fill() {
    let mut c = logged_on(GapPolicy::Reconnect);
    let fills = vec![(dec!(0.4), dec!(100), false), (dec!(0.6), dec!(100), false)];
    c.transport_mut().acceptor.orders.push_back(OrderScript::AckThenFill(fills));
    c.place(limit("q1", Side::Buy, dec!(1), dec!(100), Tif::PostOnly), t(10)).unwrap();
    assert_eq!(c.order("q1").unwrap().status, OrderStatus::Pending);
    let nos = c.transport_mut().acceptor.sent_by_client("D")[0].clone();
    assert_eq!((nos.get(40), nos.get(18), nos.get(59)), (Some("2"), Some("6"), None), "LIMIT_MAKER");
    let ev = poll(&mut c, 11);
    let k = kinds(&ev);
    assert_eq!(k.len(), 3);
    assert_eq!(k[0], ExecKind::Ack);
    let ExecKind::Fill(f1) = &k[1] else { panic!("{k:?}") };
    assert_eq!((f1.qty, f1.price, f1.role, f1.fee, f1.remaining), (dec!(0.4), dec!(100), Role::Maker, dec!(0.04), dec!(0.6)));
    let ExecKind::Fill(f2) = &k[2] else { panic!("{k:?}") };
    assert_eq!((f2.qty, f2.remaining), (dec!(0.6), dec!(0)));
    let o = c.order("q1").unwrap();
    assert_eq!(o.status, OrderStatus::Filled);
    assert_eq!((o.filled_qty, o.fees_quote, o.venue_order_id), (dec!(1), dec!(0.1), Some(100)));
    assert_eq!(o.view().avg_price, Some(dec!(100)));
    assert!(o.pending.is_none() && !o.unknown);
    assert!(c.open_orders().is_empty());
    // Events carry the runtime's ids.
    let FixEvent::Exec(e) = &ev[0] else { panic!() };
    assert_eq!((e.client_id.as_str(), &e.instrument, e.side), ("q1", &btc(), Side::Buy));
    no_violations(&mut c);
}

#[test]
fn duplicate_reports_never_double_count() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("d1", Side::Sell, dec!(2), dec!(50), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.transport_mut().acceptor.fill("d1", dec!(1), dec!(50), true);
    let ev = poll(&mut c, 12);
    let ExecKind::Fill(f) = &kinds(&ev)[0] else { panic!("{ev:?}") };
    assert_eq!(f.role, Role::Taker);
    // A new report repeating the same CumQty is a duplicate for the order.
    let dup = [
        (11, "d1".to_string()),
        (14, "1".into()),
        (31, "50".into()),
        (32, "1".into()),
        (39, "1".into()),
        (54, "2".into()),
        (55, "BTCUSDT".into()),
        (150, "F".into()),
    ];
    c.transport_mut().acceptor.push("8", &dup);
    assert!(kinds(&poll(&mut c, 13)).is_empty());
    // The same frame byte for byte (an old MsgSeqNum, PossDup unset) ends the
    // session instead of being applied twice.
    c.transport_mut().acceptor.repeat_last_frame();
    let ev = poll(&mut c, 14);
    assert!(kinds(&ev).is_empty());
    assert!(matches!(
        &ev[..],
        [FixEvent::Disconnected { cause: DisconnectCause::Session(EndReason::SequenceTooLow { .. }), .. }]
    ));
    let o = c.order("d1").unwrap();
    assert_eq!((o.filled_qty, o.status), (dec!(1), OrderStatus::PartiallyFilled));
    assert_eq!(c.stats().duplicates, 1);
}

#[test]
fn venue_reject_and_session_reject() {
    let mut c = logged_on(GapPolicy::Reconnect);
    let acc = &mut c.transport_mut().acceptor;
    acc.orders.push_back(OrderScript::Reject { code: -2010, text: "Order would immediately match and take.".into() });
    acc.orders.push_back(OrderScript::SessionReject("Invalid quantity".into()));
    c.place(limit("r1", Side::Buy, dec!(1), dec!(100), Tif::PostOnly), t(10)).unwrap();
    c.place(limit("r2", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    let ev = poll(&mut c, 11);
    assert_eq!(
        kinds(&ev),
        [
            ExecKind::Reject { reason: "-2010: Order would immediately match and take.".into() },
            ExecKind::Reject { reason: "-1102: Invalid quantity".into() },
        ]
    );
    assert!(ev.contains(&FixEvent::SessionReject {
        client_id: Some("r2".into()),
        code: Some(-1102),
        reason: "-1102: Invalid quantity".into(),
    }));
    for id in ["r1", "r2"] {
        assert_eq!(c.order(id).unwrap().status, OrderStatus::Rejected);
    }
    // Ids stay taken (G3: never reuse a ClOrdID).
    assert_eq!(c.place(limit("r1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(12)), Err(ClientError::DuplicateClientId));
}

#[test]
fn cancel_by_order_id_and_cancel_reject() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("c1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    c.place(limit("c2", Side::Buy, dec!(1), dec!(99), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.cancel("c1", t(20)).unwrap();
    assert_eq!(c.cancel("c1", t(20)), Err(ClientError::RequestPending));
    let f = c.transport_mut().acceptor.sent_by_client("F")[0].clone();
    assert_eq!((f.get(11), f.get(37), f.get(41), f.get(55)), (Some("xc1"), Some("100"), None, Some("BTCUSDT")));
    let ev = poll(&mut c, 21);
    assert_eq!(kinds(&ev), [ExecKind::Cancelled { reason: "canceled".into() }]);
    assert_eq!(c.order("c1").unwrap().status, OrderStatus::Cancelled);
    assert_eq!(c.cancel("c1", t(22)), Err(ClientError::OrderTerminal));
    c.transport_mut().acceptor.cancels.push_back(CancelScript::Reject { code: -2011, text: "Unknown order sent.".into() });
    c.cancel("c2", t(30)).unwrap();
    let ev = poll(&mut c, 31);
    assert_eq!(
        ev,
        [FixEvent::CancelRejected { client_id: "c2".into(), code: Some(-2011), reason: "-2011: Unknown order sent.".into() }]
    );
    let o = c.order("c2").unwrap();
    assert_eq!((o.status, o.pending.clone()), (OrderStatus::Open, None), "a rejected cancel leaves the order as it was");
    assert_eq!(c.open_orders().len(), 1);
    // A silent peer: the cancel stays pending and a second one is refused.
    c.transport_mut().acceptor.cancels.push_back(CancelScript::Silent);
    c.cancel("c2", t(40)).unwrap();
    assert!(poll(&mut c, 41).is_empty());
    assert!(c.order("c2").unwrap().pending.is_some());
    assert_eq!(c.cancel("c2", t(42)), Err(ClientError::RequestPending));
    no_violations(&mut c);
}

#[test]
fn cancel_replace_success_and_stop_on_failure() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("o1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.cancel_replace("o1", limit("o2", Side::Buy, dec!(1), dec!(101), Tif::Gtc), t(20)).unwrap();
    assert!(matches!(c.order("o1").unwrap().pending, Some(Pending::Replace { .. })));
    let x = c.transport_mut().acceptor.sent_by_client("XCN")[0].clone();
    assert_eq!((x.get(11), x.get(37), x.get(25033), x.get(25034), x.get(44)), (Some("o2"), Some("100"), Some("1"), Some("xc1"), Some("101")));
    let ev = poll(&mut c, 21);
    assert_eq!(kinds(&ev), [ExecKind::Cancelled { reason: "canceled".into() }, ExecKind::Ack]);
    let FixEvent::Exec(first) = &ev[0] else { panic!() };
    assert_eq!(first.client_id, "o1");
    assert_eq!(c.order("o1").unwrap().status, OrderStatus::Cancelled);
    assert_eq!(c.order("o2").unwrap().status, OrderStatus::Open);
    // The cancel half fails: the new order is not attempted.
    c.transport_mut().acceptor.cancels.push_back(CancelScript::Reject { code: -2011, text: "Unknown order sent.".into() });
    c.cancel_replace("o2", limit("o3", Side::Buy, dec!(1), dec!(102), Tif::Gtc), t(30)).unwrap();
    let ev = poll(&mut c, 31);
    assert_eq!(kinds(&ev), [ExecKind::Reject { reason: "not attempted: -2011: Unknown order sent.".into() }]);
    assert!(ev.iter().any(|e| matches!(e, FixEvent::CancelRejected { client_id, .. } if client_id == "o2")));
    assert_eq!(c.order("o2").unwrap().status, OrderStatus::Open);
    assert_eq!(c.order("o3").unwrap().status, OrderStatus::Rejected);
    no_violations(&mut c);
}

#[test]
fn request_validation() {
    let mut c = logged_on(GapPolicy::Reconnect);
    let mut r = limit("ok", Side::Buy, dec!(1), dec!(100), Tif::Gtc);
    let long = "a".repeat(37);
    for bad in ["", "has space", "xc-starts-with-cancel-prefix", long.as_str()] {
        r.client_id = bad.into();
        assert_eq!(c.place(r.clone(), t(1)), Err(ClientError::InvalidClientId), "{bad:?}");
    }
    r.client_id = "ok".into();
    r.reduce_only = true;
    assert!(matches!(c.place(r.clone(), t(1)), Err(ClientError::Unsupported(_))));
    r.reduce_only = false;
    r.qty = dec!(0);
    assert!(matches!(c.place(r.clone(), t(1)), Err(ClientError::Invalid(_))));
    r.qty = dec!(1);
    r.kind = OrderKind::Market;
    r.tif = Tif::PostOnly;
    assert!(matches!(c.place(r.clone(), t(1)), Err(ClientError::Invalid(_))));
    // Fill-or-kill needs a limit price; a stop-limit exists only in the paper engine.
    r.tif = Tif::Fok;
    assert!(matches!(c.place(r.clone(), t(1)), Err(ClientError::Invalid(_))));
    r.kind = OrderKind::StopLimit { trigger: dec!(101), price: dec!(102) };
    r.tif = Tif::Gtc;
    assert!(matches!(c.place(r.clone(), t(1)), Err(ClientError::Invalid(_))));
    r.kind = OrderKind::Market;
    r.instrument = InstrumentId::new(VenueId::new("binance").unwrap(), "ETHUSDT", Kind::Spot).unwrap();
    r.tif = Tif::Ioc;
    assert_eq!(c.place(r.clone(), t(1)), Err(ClientError::UnknownInstrument));
    assert_eq!(c.cancel("nope", t(1)), Err(ClientError::UnknownOrder));
    // A stop order maps onto STOP_LOSS fields.
    let stop = OrderRequest { kind: OrderKind::StopMarket { trigger: dec!(90) }, side: Side::Sell, tif: Tif::Gtc, ..limit("s1", Side::Sell, dec!(1), dec!(1), Tif::Gtc) };
    c.place(stop, t(2)).unwrap();
    let d = c.transport_mut().acceptor.sent_by_client("D")[0].clone();
    assert_eq!((d.get(40), d.get(1102), d.get(1109), d.get(44)), (Some("3"), Some("90"), Some("D"), None));
    assert_eq!(c.transport_mut().acceptor.sent_by_client("D").len(), 1, "refused requests send nothing");
    c.place(limit("f1", Side::Buy, dec!(1), dec!(100), Tif::Fok), t(3)).unwrap();
    let d = c.transport_mut().acceptor.sent_by_client("D")[1].clone();
    assert_eq!((d.get(40), d.get(44), d.get(59)), (Some("2"), Some("100"), Some("4")), "fill-or-kill");
}

#[test]
fn disconnect_makes_open_orders_unknown_and_reconnect_resets_sequences() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("u1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.transport_mut().acceptor.orders.push_back(OrderScript::Silent);
    c.place(limit("u2", Side::Buy, dec!(1), dec!(99), Tif::Gtc), t(12)).unwrap();
    c.transport_mut().acceptor.drop_connection();
    let ev = poll(&mut c, 13);
    assert_eq!(
        ev,
        [FixEvent::Disconnected {
            cause: DisconnectCause::Transport(TransportError::Closed),
            unknown: vec!["u1".into(), "u2".into()],
        }]
    );
    assert_eq!(c.unknown_orders(), ["u1", "u2"]);
    assert_eq!(c.order("u2").unwrap().status, OrderStatus::Pending, "outcome unknown, not assumed (G4)");
    assert_eq!(c.place(limit("u3", Side::Buy, dec!(1), dec!(98), Tif::Gtc), t(14)), Err(ClientError::NotLoggedOn));
    // Reconnect: a fresh logon at MsgSeqNum 1; nothing is re-sent.
    c.connect(t(100)).unwrap();
    assert_eq!(poll(&mut c, 101), [FixEvent::LoggedOn]);
    let acc = &c.transport_mut().acceptor;
    assert_eq!(acc.connections, 2);
    assert_eq!(acc.sent_by_client("A")[1].seq, 1);
    assert_eq!(acc.sent_by_client("D").len(), 2, "u2 was not replayed");
    // A later report about an unknown order makes it known again.
    c.transport_mut().acceptor.fill("u2", dec!(1), dec!(99), false);
    let k = kinds(&poll(&mut c, 102));
    assert!(matches!(&k[..], [ExecKind::Fill(f)] if f.qty == dec!(1)));
    assert_eq!(c.order("u2").unwrap().status, OrderStatus::Filled);
    assert_eq!(c.unknown_orders(), ["u1"]);
    no_violations(&mut c);
}

#[test]
fn inbound_gap_on_binance_policy_logs_out_and_flags_orders() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("g1", Side::Buy, dec!(2), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    let acc = &mut c.transport_mut().acceptor;
    acc.skip_seq(2);
    acc.fill("g1", dec!(1), dec!(100), false);
    let ev = poll(&mut c, 12);
    assert_eq!(ev[0], FixEvent::Gap { expected: 3, received: 5 });
    assert!(matches!(kinds(&ev)[..], [ExecKind::Fill(_)]), "the report after the gap is still applied");
    // The client logged out; the acceptor's acknowledgment ends the session.
    assert_eq!(c.transport_mut().acceptor.sent_by_client("5").len(), 1);
    assert_eq!(c.session().state(), SessionState::AwaitingLogout);
    let ev = poll(&mut c, 13);
    assert_eq!(
        ev,
        [FixEvent::Disconnected { cause: DisconnectCause::Session(EndReason::LogoutComplete), unknown: vec!["g1".into()] }]
    );
    let o = c.order("g1").unwrap();
    assert!(o.unknown);
    assert_eq!((o.status, o.filled_qty), (OrderStatus::PartiallyFilled, dec!(1)));
}

#[test]
fn inbound_gap_with_resend_policy_recovers_in_session() {
    let mut c = logged_on(GapPolicy::RequestResend);
    c.place(limit("h1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11); // ack = seq 2
    c.transport_mut().acceptor.skip_seq(1); // seq 3 lost
    c.transport_mut().acceptor.push("0", &[]); // seq 4
    let ev = poll(&mut c, 12);
    assert_eq!(ev, [FixEvent::Gap { expected: 3, received: 4 }]);
    let rr = c.transport_mut().acceptor.sent_by_client("2")[0].clone();
    assert_eq!((rr.get(7), rr.get(16)), (Some("3"), Some("0")));
    // The acceptor gap-fills 3 -> 5 (PossDup), then carries on at 5.
    let fill = [(43u32, "Y".to_string()), (123, "Y".into()), (36, "5".into())];
    c.transport_mut().acceptor.push_at(3, "4", &fill);
    c.transport_mut().acceptor.fill("h1", dec!(1), dec!(100), false);
    let ev = poll(&mut c, 13);
    assert!(matches!(&ev[..], [FixEvent::Exec(_)]), "no new gap: {ev:?}");
    assert_eq!(c.session().state(), SessionState::Active);
    assert_eq!(c.session().expected_in_seq(), 6);
    assert_eq!(c.order("h1").unwrap().status, OrderStatus::Filled);
    no_violations(&mut c);
}

#[test]
fn heartbeats_test_requests_and_timeout_on_the_injected_clock() {
    let mut c = logged_on(GapPolicy::Reconnect);
    // The acceptor asks; the client answers with the same TestReqID.
    c.transport_mut().acceptor.push("1", &[(112, "are-you-there".into())]);
    assert!(poll(&mut c, 1_000).is_empty());
    let hb = c.transport_mut().acceptor.sent_by_client("0")[0].clone();
    assert_eq!(hb.get(112), Some("are-you-there"));
    // Quiet for HeartBtInt: the client sends TestRequest; the answer clears it.
    assert!(poll(&mut c, 31_000).is_empty());
    assert_eq!(c.transport_mut().acceptor.sent_by_client("1").len(), 1);
    assert!(poll(&mut c, 31_001).is_empty());
    // The peer goes mute: the next TestRequest is never answered.
    c.transport_mut().acceptor.mute = true;
    assert!(poll(&mut c, 61_001).is_empty());
    assert_eq!(c.transport_mut().acceptor.sent_by_client("1").len(), 2);
    assert!(poll(&mut c, 91_000).is_empty());
    let ev = poll(&mut c, 91_001);
    assert_eq!(
        ev,
        [FixEvent::Disconnected { cause: DisconnectCause::Session(EndReason::TestRequestTimeout), unknown: vec![] }]
    );
    no_violations(&mut c);
}

#[test]
fn maintenance_news_and_peer_logout() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.transport_mut().acceptor.push("B", &[(148, "You'll be disconnected in 30 seconds. Please reconnect.".into())]);
    let ev = poll(&mut c, 5);
    assert_eq!(ev, [FixEvent::Maintenance("You'll be disconnected in 30 seconds. Please reconnect.".into())]);
    c.transport_mut().acceptor.push("5", &[(58, "Logout".into())]);
    let ev = poll(&mut c, 6);
    assert!(matches!(&ev[..], [FixEvent::Disconnected { cause: DisconnectCause::Session(EndReason::PeerLogout), .. }]));
    assert_eq!(c.transport_mut().acceptor.sent_by_client("5").len(), 1, "peer logout acknowledged");
    assert!(!c.is_connected());
}

#[test]
fn clean_logout() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.logout(t(10)).unwrap();
    let ev = poll(&mut c, 11);
    assert!(matches!(&ev[..], [FixEvent::Disconnected { cause: DisconnectCause::Session(EndReason::LogoutComplete), .. }]));
    no_violations(&mut c);
}

#[test]
fn garbage_and_garbled_frames_never_panic() {
    // A frame with a bad checksum is dropped (the loss then shows as a gap).
    let mut c = logged_on(GapPolicy::Reconnect);
    c.transport_mut().acceptor.push("0", &[]);
    c.transport_mut().acceptor.corrupt_last_checksum();
    assert!(poll(&mut c, 2).is_empty());
    assert_eq!(c.stats().garbled, 1);
    assert_eq!(c.session().expected_in_seq(), 2);
    // Bytes that are not FIX end the session as corrupt.
    c.transport_mut().acceptor.push_raw(b"HTTP/1.1 400 Bad Request\r\n\r\n");
    let ev = poll(&mut c, 3);
    assert!(matches!(&ev[..], [FixEvent::Disconnected { cause: DisconnectCause::Corrupt(_), .. }]), "{ev:?}");
    // Random bytes after logon, many seeds: no panic, state stays consistent.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    for round in 0..300 {
        let mut c = logged_on(GapPolicy::RequestResend);
        let len = 1 + (round % 97);
        let junk: Vec<u8> = (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                if seed.is_multiple_of(5) { 1 } else { seed as u8 }
            })
            .collect();
        let mut prefixed = b"8=FIX.4.4\x019=".to_vec();
        prefixed.extend_from_slice(&junk);
        let bytes = if round % 2 == 0 { junk } else { prefixed };
        c.transport_mut().acceptor.push_raw(&bytes);
        let _ = poll(&mut c, 2);
        let _ = poll(&mut c, 40_000);
        let _ = c.open_orders();
    }
}

#[test]
fn paper_mode_never_constructs_the_client() {
    use crate::config::{ExecutionConfig, ExecutionMode};
    // The only public route to a client goes through the gate.
    let paper = ExecutionConfig { mode: ExecutionMode::Paper };
    assert!(FixPermit::check(&paper).is_err());
    assert!(FixPermit::check(&ExecutionConfig::default()).is_err());
}

// ---- REV-01: races and lost reports -----------------------------------------

/// The fields every `ExecutionReport <8>` of the tests below shares.
fn er(cl: &str, orig: Option<&str>, exec_type: &str, status: &str, cum: &str, last: &str) -> Vec<(u32, String)> {
    let mut f = vec![(11u32, cl.to_string()), (14, cum.into()), (32, last.into()), (39, status.into())];
    if let Some(orig) = orig {
        f.push((41, orig.into()));
    }
    f.extend([(54, "1".into()), (55, "BTCUSDT".into()), (150, exec_type.into())]);
    f
}

#[test]
fn a_fill_that_beats_a_cancel_replace_does_not_leave_a_phantom_order() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("o1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    // The venue fills o1 before it sees the XCN: the cancel half fails and o2 is never attempted.
    c.transport_mut().acceptor.fill("o1", dec!(1), dec!(100), false);
    c.cancel_replace("o1", limit("o2", Side::Buy, dec!(1), dec!(101), Tif::Gtc), t(20)).unwrap();
    let ev = poll(&mut c, 21);
    let k = kinds(&ev);
    assert!(matches!(&k[..], [ExecKind::Fill(_), ExecKind::Reject { .. }]), "{ev:?}");
    assert_eq!(c.order("o1").unwrap().status, OrderStatus::Filled);
    assert_eq!(c.order("o2").unwrap().status, OrderStatus::Rejected);
    assert!(c.open_orders().is_empty(), "o2 never reached the book");
    assert_eq!(c.stats().foreign_reports, 0, "the cancel reject is ours");
}

#[test]
fn a_cancel_report_carries_fills_whose_reports_were_lost() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("m1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.transport_mut().acceptor.drop_connection();
    poll(&mut c, 12);
    c.connect(t(100)).unwrap();
    poll(&mut c, 101);
    // 0.4 traded during the outage (never replayed), then the order was canceled.
    let mut f = er("web-1", Some("m1"), "4", "4", "0.4", "0");
    f.push((25017, "40".into()));
    c.transport_mut().acceptor.push("8", &f);
    let ev = poll(&mut c, 102);
    assert!(kinds(&ev).iter().any(|k| matches!(k, ExecKind::Cancelled { .. })));
    let o = c.order("m1").unwrap();
    assert_eq!(o.status, OrderStatus::Cancelled);
    assert_eq!((o.filled_qty, o.cum_quote, o.missed_fill_qty), (dec!(0.4), dec!(40), dec!(0.4)));
    assert_eq!(c.unknown_orders(), ["m1"], "0.4 BTC the event stream never showed must be reconciled");
    c.prune_terminal();
    assert!(c.order("m1").is_some(), "not forgotten before it is reconciled");
}

#[test]
fn a_partial_fill_does_not_answer_the_cancel_in_flight() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("p1", Side::Buy, dec!(2), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.transport_mut().acceptor.cancels.push_back(CancelScript::Silent);
    c.cancel("p1", t(20)).unwrap();
    let seq = c.transport_mut().acceptor.sent_by_client("F")[0].seq;
    c.transport_mut().acceptor.fill("p1", dec!(1), dec!(100), false);
    poll(&mut c, 21);
    // The cancel itself is refused at session level (e.g. outside RecvWindow).
    let rej = [(45u32, seq.to_string()), (372, "F".into()), (25016, "-1021".into()), (58, "Timestamp outside recvWindow.".into())];
    c.transport_mut().acceptor.push("3", &rej);
    let ev = poll(&mut c, 22);
    assert!(matches!(&ev[..], [FixEvent::SessionReject { client_id: Some(id), .. }] if id == "p1"), "{ev:?}");
    assert_eq!(c.order("p1").unwrap().pending, None);
    c.cancel("p1", t(30)).expect("the resting order can still be canceled");
    assert_eq!(kinds(&poll(&mut c, 31)), [ExecKind::Cancelled { reason: "canceled".into() }]);
}

#[test]
fn a_partial_fill_does_not_answer_the_replace_in_flight() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("p1", Side::Buy, dec!(2), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.transport_mut().acceptor.cancels.push_back(CancelScript::Silent);
    c.cancel_replace("p1", limit("p2", Side::Buy, dec!(2), dec!(101), Tif::Gtc), t(20)).unwrap();
    let seq = c.transport_mut().acceptor.sent_by_client("XCN")[0].seq;
    c.transport_mut().acceptor.fill("p1", dec!(1), dec!(100), false);
    poll(&mut c, 21);
    let rej = [(45u32, seq.to_string()), (372, "XCN".into()), (25016, "-1021".into())];
    c.transport_mut().acceptor.push("3", &rej);
    poll(&mut c, 22);
    assert_eq!(c.order("p2").unwrap().status, OrderStatus::Rejected);
    assert_eq!(c.order("p1").unwrap().pending, None);
    assert_eq!(c.open_orders().len(), 1);
}

#[test]
fn a_backend_timeout_is_an_unknown_outcome_not_a_reject() {
    // Binance -1007 / -1006: "execution status unknown", the order may rest on the book.
    let mut c = logged_on(GapPolicy::Reconnect);
    let acc = &mut c.transport_mut().acceptor;
    acc.orders.push_back(OrderScript::Reject { code: -1007, text: "Timeout waiting for response from backend server.".into() });
    acc.orders.push_back(OrderScript::Silent);
    c.place(limit("t1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    c.place(limit("t2", Side::Buy, dec!(1), dec!(99), Tif::Gtc), t(10)).unwrap();
    let seq = c.transport_mut().acceptor.sent_by_client("D")[1].seq;
    let rej = [(45u32, seq.to_string()), (372, "D".into()), (25016, "-1006".into())];
    c.transport_mut().acceptor.push("3", &rej);
    let ev = poll(&mut c, 11);
    assert!(kinds(&ev).is_empty(), "no Reject event for an order that may be live: {ev:?}");
    for id in ["t1", "t2"] {
        assert!(!c.order(id).unwrap().status.is_terminal(), "{id}");
    }
    assert_eq!(c.unknown_orders(), ["t1", "t2"]);
    // t1 did reach the book: its report settles it.
    c.transport_mut().acceptor.push("8", &er("t1", None, "0", "0", "0", "0"));
    assert_eq!(kinds(&poll(&mut c, 12)), [ExecKind::Ack]);
    assert_eq!(c.unknown_orders(), ["t2"]);
}

#[test]
fn a_timed_out_cancel_replace_leaves_both_orders_unknown() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("o1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.transport_mut().acceptor.cancels.push_back(CancelScript::Reject { code: -1007, text: "Timeout.".into() });
    c.cancel_replace("o1", limit("o2", Side::Buy, dec!(1), dec!(101), Tif::Gtc), t(20)).unwrap();
    let ev = poll(&mut c, 21);
    assert!(kinds(&ev).is_empty(), "{ev:?}");
    assert_eq!(c.unknown_orders(), ["o1", "o2"]);
}

#[test]
fn another_sessions_cancel_with_our_cancel_id_is_not_ours() {
    // Every session of the account sees every report (ResponseMode EVERYTHING), and a second
    // client with the same prefix also counts from xc1.
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("a1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    c.transport_mut().acceptor.cancels.push_back(CancelScript::Silent);
    c.cancel("a1", t(20)).unwrap();
    c.transport_mut().acceptor.push("8", &er("xc1", Some("their-order"), "4", "4", "0", "0"));
    assert!(kinds(&poll(&mut c, 21)).is_empty());
    assert_eq!(c.order("a1").unwrap().status, OrderStatus::Open);
    assert_eq!(c.stats().foreign_reports, 1);
}

#[test]
fn a_resent_fill_is_applied_once() {
    let mut c = logged_on(GapPolicy::RequestResend);
    c.place(limit("h1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11); // ack = seq 2
    c.transport_mut().acceptor.skip_seq(1); // the 0.4 fill (seq 3) is lost
    let mut second = er("h1", None, "F", "2", "1", "0.6");
    second.extend([(31u32, "100".into()), (25017, "100".into())]);
    c.transport_mut().acceptor.push("8", &second); // seq 4
    let k = kinds(&poll(&mut c, 12));
    assert!(matches!(&k[..], [ExecKind::Fill(f)] if f.qty == dec!(0.6)), "{k:?}");
    assert_eq!(c.order("h1").unwrap().missed_fill_qty, dec!(0.4));
    assert_eq!(c.unknown_orders(), ["h1"]);
    let mut first = vec![(43u32, "Y".to_string())];
    first.extend(er("h1", None, "F", "1", "0.4", "0.4"));
    first.extend([(31u32, "100".into()), (25017, "40".into())]);
    c.transport_mut().acceptor.push_at(3, "8", &first);
    let k = kinds(&poll(&mut c, 13));
    assert!(matches!(&k[..], [ExecKind::Fill(f)] if f.qty == dec!(0.4)), "the resent fill reaches the runtime: {k:?}");
    let o = c.order("h1").unwrap();
    assert_eq!((o.status, o.filled_qty, o.cum_quote, o.missed_fill_qty), (OrderStatus::Filled, dec!(1), dec!(100), dec!(0)));
    assert!(c.unknown_orders().is_empty());
}

#[test]
fn an_unreadable_execution_report_is_not_silently_lost() {
    let mut c = logged_on(GapPolicy::Reconnect);
    c.place(limit("b1", Side::Buy, dec!(1), dec!(100), Tif::Gtc), t(10)).unwrap();
    poll(&mut c, 11);
    // A well-formed frame (no sequence gap will show) whose report does not parse.
    let mut f = er("b1", None, "F", "2", "1", "1");
    f.push((31, "not-a-price".into()));
    c.transport_mut().acceptor.push("8", &f);
    poll(&mut c, 12);
    assert_eq!(c.stats().garbled, 1);
    assert_eq!(c.unknown_orders(), ["b1"]);
}
