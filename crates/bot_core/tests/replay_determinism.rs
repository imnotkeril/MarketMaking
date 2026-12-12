//! Replay acceptance (F3-04): the same inputs always give the same digest and
//! the same `fills.csv`, whatever order equal-time rows arrive in, and a hole
//! in the data is never bridged.
//!
//! Fixture: 4 minutes of BTCUSDT perp from `pf_book` / `pf_trades` /
//! `pf_clock`, one JSON row per line.

use std::fs;
use std::path::{Path, PathBuf};

use bot_core::platform::runtime::capture::{self, Caps, Capture, Frame, Header};
use bot_core::platform::runtime::core::{build_account, Input, InputKind, InstanceCore};
use bot_core::platform::runtime::replay::{replay_capture, HistoryHost, Summary, Window};
use bot_core::platform::runtime::source_pf::{order_rows, BookRow, ClockRow, Offsets, Timed, TradeRow};
use bot_core::platform::runtime::testkit::{instrument, schedules};
use bot_core::platform::runtime::InstanceCfg;
use bot_core::platform::strategies::registry;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use shared_core::market::{Execution, InstrumentId, MdEvent};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Row {
    Clock(ClockRow),
    Book(BookRow),
    Trade(TradeRow),
}

struct Fixture {
    events: Vec<MdEvent>,
    clock: Offsets,
}

impl Fixture {
    fn timed(&self) -> Vec<Timed> {
        order_rows(self.events.clone(), &self.clock)
    }
}

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn fixture() -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/f3/btcusdt_4min.jsonl");
    let id: InstrumentId = "binance_usdm:BTCUSDT:perp".parse().unwrap();
    let (mut events, mut clock) = (Vec::new(), Vec::new());
    for line in fs::read_to_string(path).unwrap().lines() {
        match serde_json::from_str(line).unwrap() {
            Row::Clock(r) => clock.push(r),
            Row::Book(r) => events.push(r.into_event(&id).unwrap()),
            Row::Trade(r) => events.push(r.into_event(&id).unwrap()),
        }
    }
    assert!(events.len() > 1_500, "only {} rows", events.len());
    Fixture { events, clock: Offsets::new(clock) }
}

fn cfg(every: u32, cancel_after: u32) -> InstanceCfg {
    InstanceCfg::from_yaml(&format!(
        "id: probe-btc\nstrategy: probe\nparams: {{ every_secs: {every}, cancel_after_secs: {cancel_after} }}\n\
         instruments: [\"binance_usdm:BTCUSDT:perp\"]\nfee_tier: {{ binance_usdm: retail }}\n\
         latency: {{ binance_usdm: {{ order_ms: 50, cancel_ms: 50 }} }}\n"
    ))
    .unwrap()
}

fn window() -> Window {
    Window { from: at("2026-12-11T23:16:00Z"), to: at("2026-12-11T23:20:00Z"), warmup: Duration::zero() }
}

/// Output directory of one test run; empty.
fn dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("f3_replay").join(name);
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn host(dir: &Path, cfg: &InstanceCfg, window: &Window) -> HistoryHost {
    HistoryHost::new(cfg, &[instrument()], schedules(), window, dir).unwrap()
}

fn run(name: &str, cfg: &InstanceCfg, rows: Vec<Timed>) -> (Summary, String) {
    let out = dir(name);
    let mut host = host(&out, cfg, &window());
    host.feed(rows).unwrap();
    let summary = host.finish().unwrap();
    for file in ["fills.csv", "decisions.log", "summary.json"] {
        assert!(out.join(file).exists(), "{file} missing");
    }
    (summary, fs::read_to_string(out.join("fills.csv")).unwrap())
}

#[test]
fn should_give_identical_digest_and_fills_for_two_replays() {
    let f = fixture();
    let (a, fills_a) = run("twice_a", &cfg(10, 9), f.timed());
    let (b, fills_b) = run("twice_b", &cfg(10, 9), f.timed());
    assert_eq!(a, b);
    assert_eq!(fills_a, fills_b);
    assert!(a.fills > 0, "a replay without fills proves nothing: {a:?}");
    assert_eq!(fills_a.lines().count() as u64, a.fills + 1);
    let (other, _) = run("twice_c", &cfg(11, 9), f.timed());
    assert_ne!(a.digest, other.digest, "the digest must react to a changed parameter");
}

#[test]
fn should_not_depend_on_the_order_of_equal_time_rows() {
    let mut f = fixture();
    // Coarser receive times make hundreds of ties.
    for e in &mut f.events {
        e.ts_local = DateTime::from_timestamp_millis(e.ts_local.timestamp_millis() / 250 * 250).unwrap();
    }
    let expected = run("ties_a", &cfg(10, 9), f.timed());
    f.events.reverse();
    assert_eq!(run("ties_b", &cfg(10, 9), f.timed()), expected);
    // A fixed permutation: 7919 is prime and larger than the row count.
    let n = f.events.len();
    assert!(n < 7919);
    f.events = (0..n).map(|i| f.events[i * 7919 % n].clone()).collect();
    assert_eq!(run("ties_c", &cfg(10, 9), f.timed()), expected);
}

#[test]
fn should_rest_nothing_and_fill_nothing_across_a_hole() {
    // One order at 23:17:00 that would rest for 59 s; data stops 1 s later.
    let cfg = cfg(60, 59);
    let (hole, back) = (at("2026-12-11T23:17:01Z"), at("2026-12-11T23:18:01Z"));
    let (before, rest): (Vec<_>, Vec<_>) = fixture().timed().into_iter().partition(|r| r.at < hole);
    let after: Vec<_> = rest.into_iter().filter(|r| r.at >= back).collect();

    let out = dir("hole");
    let mut h = host(&out, &cfg, &window());
    h.feed(before).unwrap();
    let resting = h.core().account().exec().open_orders();
    assert_eq!(resting.len(), 1, "the test needs an order resting at the start of the hole");
    let id = resting[0].req.client_id.clone();
    h.feed(after[..1].to_vec()).unwrap();
    assert!(h.core().account().exec().open_orders().is_empty(), "an order survived the hole");
    h.feed(after[1..].to_vec()).unwrap();
    let summary = h.finish().unwrap();
    assert_eq!(summary.holes, 1);

    for line in fs::read_to_string(out.join("fills.csv")).unwrap().lines().skip(1) {
        let ts = at(line.split(',').next().unwrap());
        assert!(ts < hole || ts >= back, "fill inside the hole: {line}");
        assert!(ts < back || !line.contains(&format!(",{id},")), "order {id} filled across the hole");
    }
    let log = fs::read_to_string(out.join("decisions.log")).unwrap();
    let cancelled = log.lines().find(|l| l.contains(&format!("\"{id}\"")) && l.contains("cancelled")).expect("cancelled");
    let ts = at(cancelled.split(' ').next().unwrap());
    assert!(ts > hole && ts < hole + Duration::seconds(7), "cancelled at {ts}");
}

#[test]
fn should_mute_orders_until_the_warmup_ends() {
    let window = Window { from: at("2026-12-11T23:18:00Z"), warmup: Duration::minutes(2), ..window() };
    let mut h = host(&dir("warmup"), &cfg(10, 9), &window);
    h.feed(fixture().timed()).unwrap();
    let summary = h.finish().unwrap();
    assert!(summary.refused["warmup"] > 5, "{summary:?}");
    assert!(summary.orders > 5, "{summary:?}");
}

/// Plays a live host: drives a core and captures what it was fed. Every third
/// batch of intents fails to be stored. Returns the digest and the input count.
fn captured(path: &Path, caps: Caps) -> (String, usize) {
    let cfg = cfg(10, 9);
    let now = window().from;
    let header = Header::new(&cfg, 7, now, vec![instrument()], schedules(), "test");
    let account = build_account(&cfg, &[instrument()], schedules(), now).unwrap();
    let mut core = InstanceCore::new(&cfg, account, registry::build(&cfg).unwrap(), 7, now).unwrap();
    let mut cap = Capture::create(path, &header, caps).unwrap();
    let start = Input { at: now, kind: InputKind::Start { warmup: false } };
    let market = fixture().timed().into_iter().map(|r| Input { at: r.at, kind: InputKind::Market(r.event) });
    let (mut batches, mut inputs) = (0, 0);
    for input in std::iter::once(start).chain(market) {
        if cap.is_full(input.at) {
            break;
        }
        cap.push(&Frame::Input(input.clone())).unwrap();
        inputs += 1;
        let mut out = core.step(input).unwrap();
        while !out.intents.is_empty() {
            batches += 1;
            let stored = if batches % 3 == 0 { Err("disk full".to_owned()) } else { Ok(()) };
            cap.push(&Frame::Storage(stored.clone().err())).unwrap();
            out = core.resume(stored).unwrap();
        }
    }
    cap.finish(&core.digest()).unwrap();
    (core.digest(), inputs)
}

fn no_caps() -> Caps {
    Caps { max_bytes: u64::MAX, max_time: Duration::days(1) }
}

#[test]
fn should_reproduce_the_live_digest_from_a_capture() {
    let dir = dir("capture");
    let path = dir.join("live.cap");
    let (digest, _) = captured(&path, no_caps());
    let a = replay_capture(&path, None, &dir.join("a")).unwrap();
    let b = replay_capture(&path, Some(&cfg(10, 9)), &dir.join("b")).unwrap();
    assert_eq!((a.digest.as_str(), a.live_digest.as_deref()), (digest.as_str(), Some(digest.as_str())));
    assert!(a.refused["storage"] > 0, "{a:?}");
    assert!(a.fills > 0);
    assert_eq!(a, b);
    assert_eq!(fs::read(dir.join("a/fills.csv")).unwrap(), fs::read(dir.join("b/fills.csv")).unwrap());
    let err = replay_capture(&path, Some(&cfg(11, 9)), &dir.join("c")).unwrap_err();
    assert!(err.to_string().contains("different config"), "{err}");
}

#[test]
fn should_stop_at_the_caps_and_still_replay() {
    let dir = dir("caps");
    let path = dir.join("live.cap");
    for caps in [Caps { max_bytes: 200_000, ..no_caps() }, Caps { max_time: Duration::seconds(60), ..no_caps() }] {
        let (digest, inputs) = captured(&path, caps);
        assert!((100..1_500).contains(&inputs), "{inputs}");
        assert_eq!(replay_capture(&path, None, &dir.join("out")).unwrap().live_digest, Some(digest));
    }
}

#[test]
fn should_report_a_capture_cut_by_a_crash() {
    let dir = dir("cut");
    let path = dir.join("live.cap");
    captured(&path, no_caps());
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
    let s = replay_capture(&path, None, &dir.join("out")).unwrap();
    assert_eq!(s.live_digest, None, "half a capture proves nothing");
    assert!(s.inputs > 100);
    fs::write(&path, b"not a capture").unwrap();
    assert!(capture::open(&path).is_err());
}
