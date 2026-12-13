//! Deterministic Binance-shaped frames: ETH at ~2000, 0.01 tick, every tick filled, eight decimals as the venue sends them.

use std::collections::BTreeMap;
use std::fmt::Write;

/// Levels per side of the seed book (the feed's REST snapshot size).
const SNAPSHOT_LEVELS: i64 = 1000;
/// Best bid of the resting state, in ticks of 0.01.
const BASE: i64 = 200_000;
/// Frames in a ring. Even, so that the touch is back at the start when the ring repeats.
pub const RING: usize = 64;

/// Small deterministic generator (an LCG), so every run times the same frames.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

/// Wire format of a frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    Spot,
    /// USD-M adds `T` and `pu`, which the platform parser needs.
    UsdM,
}

type Side = BTreeMap<i64, u64>;

fn push_side(out: &mut String, key: char, levels: impl Iterator<Item = (i64, u64)>) {
    let _ = write!(out, ",\"{key}\":[");
    for (i, (tick, size)) in levels.enumerate() {
        let sep = if i == 0 { "" } else { "," };
        let _ = write!(out, "{sep}[\"{}.{:02}000000\",\"{}.{:04}0000\"]", tick / 100, tick % 100, size / 10_000, size % 10_000);
    }
    out.push(']');
}

fn frame(wire: Wire, first: u64, last: u64, bids: &Side, asks: &Side) -> String {
    let mut s = format!(
        "{{\"stream\":\"ethusdt@depth@100ms\",\"data\":{{\"e\":\"depthUpdate\",\"E\":1796597495869,\"s\":\"ETHUSDT\",\"U\":{first},\"u\":{last}"
    );
    if wire == Wire::UsdM {
        let _ = write!(s, ",\"T\":1796597495868,\"pu\":{}", first - 1);
    }
    push_side(&mut s, 'b', bids.iter().rev().map(|(t, q)| (*t, *q)));
    push_side(&mut s, 'a', asks.iter().map(|(t, q)| (*t, *q)));
    s.push_str("}}");
    s
}

/// One frame that carries the whole seed book.
pub fn snapshot() -> String {
    let mut rng = Rng(7);
    let mut side = |from: i64| (from..from + SNAPSHOT_LEVELS).map(|t| (t, 1 + rng.below(200_000))).collect::<Side>();
    let (bids, asks) = (side(BASE - SNAPSHOT_LEVELS + 1), side(BASE + 1));
    frame(Wire::Spot, 1, 1, &bids, &asks)
}

/// [`RING`] diffs with `per_side` changed levels per side. The touch jumps `shift` ticks up, then back down, and so on;
/// the other changes are new sizes near the touch.
pub fn diffs(wire: Wire, per_side: usize, shift: i64) -> Vec<String> {
    let mut rng = Rng(11);
    let span = u64::try_from(per_side * 4).expect("small");
    (0..RING)
        .map(|i| {
            let up = i % 2 == 0;
            let best_bid = if up { BASE + shift } else { BASE };
            let (mut bids, mut asks) = (Side::new(), Side::new());
            for t in BASE + 1..=BASE + shift {
                let size = 1 + rng.below(200_000);
                bids.insert(t, if up { size } else { 0 });
                asks.insert(t, if up { 0 } else { size });
            }
            while bids.len() < per_side {
                bids.insert(best_bid - i64::try_from(rng.below(span)).expect("small"), 1 + rng.below(200_000));
            }
            while asks.len() < per_side {
                asks.insert(best_bid + 1 + i64::try_from(rng.below(span)).expect("small"), 1 + rng.below(200_000));
            }
            let first = 2 + 10 * i as u64;
            frame(wire, first, first + 9, &bids, &asks)
        })
        .collect()
}

pub const TRADE: &str = r#"{"stream":"ethusdt@trade","data":{"e":"trade","E":1796597495869,"s":"ETHUSDT","t":2893456712,"p":"2000.01000000","q":"0.25340000","T":1796597495868,"m":true,"M":true}}"#;
