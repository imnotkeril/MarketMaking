//! Window metrics of the S6 screener (pure functions, no I/O).
//!
//! Input: the book snapshots and trades of one coin over one sampling window,
//! all on the exchange clock (ms). Output: spread / depth / volume / volatility
//! and the economics of a simulated passive maker at the touch, with the
//! S4-L01 fill rules (`research/s4_longtail/paper_mm.py`) at the book cadence:
//!
//! - one order of `quote_usd` per side at the touch, joining the back of the
//!   displayed size; a new touch price = cancel and re-join at the back;
//!   while the price holds, `queue = min(queue, displayed)` (a shrinking level
//!   moves us up);
//! - a print at our price eats the queue ahead first, the rest fills us;
//!   a print through our price fills us (the level was swept) - both capped at
//!   the print's size and at our remaining order (fills never exceed volume);
//! - after a full fill the side re-quotes on the next snapshot.
//!
//! Per fill: edge = signed (mid - fill price) in bps of the mid at the fill;
//! markout(h) = signed mid move from the fill to fill + h (negative = adverse);
//! realized spread = edge + markout; net = realized spread - maker fee. All
//! averages are notional-weighted; the struct keeps sums and weights so many
//! windows aggregate exactly (`sum(x) / sum(w)`).

/// One book snapshot: levels best first, `(price, base qty)`.
#[derive(Debug, Clone, PartialEq)]
pub struct BookSnap {
    pub ts_ms: i64,
    pub bids: Vec<(f64, f64)>,
    pub asks: Vec<(f64, f64)>,
}

impl BookSnap {
    /// Mid of a sane two-sided book (`bid < ask`, both positive).
    #[must_use]
    pub fn mid(&self) -> Option<f64> {
        let (b, a) = (self.bids.first()?.0, self.asks.first()?.0);
        (b > 0.0 && a > b).then_some(f64::midpoint(b, a))
    }

    /// Quoted spread in bps of the mid.
    #[must_use]
    pub fn spread_bps(&self) -> Option<f64> {
        let m = self.mid()?;
        Some((self.asks[0].0 - self.bids[0].0) / m * 1e4)
    }

    /// Quote notional resting within `bps` of the mid, both sides summed.
    #[must_use]
    pub fn depth_usd(&self, bps: f64) -> Option<f64> {
        let m = self.mid()?;
        let lo = m * (1.0 - bps / 1e4);
        let hi = m * (1.0 + bps / 1e4);
        let bid: f64 = self.bids.iter().take_while(|l| l.0 >= lo).map(|l| l.0 * l.1).sum();
        let ask: f64 = self.asks.iter().take_while(|l| l.0 <= hi).map(|l| l.0 * l.1).sum();
        Some(bid + ask)
    }
}

/// One public print. `taker_buy` = the aggressor bought (lifted the ask).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trade {
    pub ts_ms: i64,
    pub px: f64,
    pub qty: f64,
    pub taker_buy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimParams {
    /// Size of each simulated order, quote currency (USDT).
    pub quote_usd: f64,
    /// Maker fee, bps of notional (negative = rebate).
    pub fee_bps: f64,
}

/// A simulated passive fill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fill {
    pub ts_ms: i64,
    /// +1 = our bid was hit (we bought), -1 = our ask was lifted.
    pub sign: f64,
    pub px: f64,
    pub qty: f64,
    pub mid: f64,
}

impl Fill {
    #[must_use]
    pub fn notional(&self) -> f64 {
        self.px * self.qty
    }

    /// Signed edge vs the mid at the fill, bps (positive = bought below / sold above the mid).
    #[must_use]
    pub fn edge_bps(&self) -> f64 {
        self.sign * (self.mid - self.px) / self.mid * 1e4
    }

    /// Signed mid move after the fill, bps of the mid at the fill (negative = adverse).
    #[must_use]
    pub fn markout_bps(&self, later_mid: f64) -> f64 {
        self.sign * (later_mid - self.mid) / self.mid * 1e4
    }
}

/// Notional-weighted sums for one markout horizon (fills whose horizon ends
/// inside the window only).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HorizonSums {
    /// Sum of fill notional (the weight).
    pub w: f64,
    /// Sum of markout x notional.
    pub markout: f64,
    /// Sum of (edge + markout) x notional = realized spread.
    pub realized: f64,
}

impl HorizonSums {
    #[must_use]
    pub fn markout_bps(&self) -> Option<f64> {
        (self.w > 0.0).then(|| self.markout / self.w)
    }

    /// Net bps per fill after the maker fee.
    #[must_use]
    pub fn net_bps(&self, fee_bps: f64) -> Option<f64> {
        (self.w > 0.0).then(|| self.realized / self.w - fee_bps)
    }
}

/// Markout horizons, ms.
pub const H5_MS: i64 = 5_000;
pub const H30_MS: i64 = 30_000;

/// Everything one sampling window yields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowMetrics {
    pub window_s: f64,
    pub n_books: u32,
    pub n_trades: u32,
    pub volume_usd: f64,
    pub spread_med_bps: Option<f64>,
    pub spread_mean_bps: Option<f64>,
    pub tick_bps: Option<f64>,
    pub depth10_usd: Option<f64>,
    pub depth50_usd: Option<f64>,
    /// Realized volatility of the mid, bps per sqrt(hour), from 10 s returns.
    pub vol_1h_bps: Option<f64>,
    pub last_mid: Option<f64>,
    pub n_fills: u32,
    /// Sum of fill notional.
    pub fill_usd: f64,
    /// Sum of edge x notional over all fills.
    pub edge_sum: f64,
    pub h5: HorizonSums,
    pub h30: HorizonSums,
    pub fee_bps: f64,
}

impl WindowMetrics {
    #[must_use]
    pub fn edge_bps(&self) -> Option<f64> {
        (self.fill_usd > 0.0).then(|| self.edge_sum / self.fill_usd)
    }
}

/// Median of a slice (sorted copy); `None` when empty.
#[must_use]
pub fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    Some(if n % 2 == 1 { s[n / 2] } else { f64::midpoint(s[n / 2 - 1], s[n / 2]) })
}

/// Index of the last book with `ts <= t`.
fn book_at(books: &[BookSnap], t: i64) -> Option<usize> {
    books.partition_point(|b| b.ts_ms <= t).checked_sub(1)
}

/// Mid of the last sane book at or before `t`.
#[must_use]
pub fn mid_at(books: &[BookSnap], t: i64) -> Option<f64> {
    let i = book_at(books, t)?;
    books[..=i].iter().rev().find_map(BookSnap::mid)
}

/// Smallest positive gap between displayed prices (the tick, as far as the
/// books show it), in bps of the mid of the first sane book.
#[must_use]
pub fn tick_bps(books: &[BookSnap]) -> Option<f64> {
    let mut px: Vec<f64> = books
        .iter()
        .take(200)
        .flat_map(|b| b.bids.iter().chain(b.asks.iter()).map(|l| l.0))
        .collect();
    px.sort_by(f64::total_cmp);
    px.dedup();
    let tick = px.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0.0).fold(f64::INFINITY, f64::min);
    let m = books.iter().find_map(BookSnap::mid)?;
    tick.is_finite().then(|| tick / m * 1e4)
}

/// Realized volatility of the mid on a 10 s grid, scaled to one hour.
#[must_use]
pub fn vol_1h_bps(books: &[BookSnap]) -> Option<f64> {
    const STEP: i64 = 10_000;
    let (t0, t1) = (books.first()?.ts_ms, books.last()?.ts_ms);
    if t1 - t0 < 6 * STEP {
        return None;
    }
    let mut prev = mid_at(books, t0)?;
    let mut sum_sq = 0.0;
    let mut t = t0 + STEP;
    while t <= t1 {
        if let Some(m) = mid_at(books, t) {
            let r = (m / prev).ln() * 1e4;
            sum_sq += r * r;
            prev = m;
        }
        t += STEP;
    }
    let span_s = ((t - STEP - t0) as f64) / 1000.0;
    Some((sum_sq / span_s * 3600.0).sqrt())
}

#[derive(Debug, Clone, Copy)]
struct Order {
    px: f64,
    remaining: f64,
    queue: f64,
}

fn same_px(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs())
}

/// Re-quote one side on a new snapshot (S4-L01 queue rules).
fn requote(order: &mut Option<Order>, levels: &[(f64, f64)], quote_usd: f64) {
    let Some(&(touch, size)) = levels.first() else {
        *order = None;
        return;
    };
    if touch <= 0.0 {
        *order = None;
        return;
    }
    match order {
        Some(o) if o.remaining > 0.0 && same_px(o.px, touch) => o.queue = o.queue.min(size),
        _ => *order = Some(Order { px: touch, remaining: quote_usd / touch, queue: size }),
    }
}

/// Applies one print to the maker side it hits; returns the filled qty.
fn hit(order: &mut Option<Order>, tr: &Trade, bid_side: bool) -> f64 {
    let Some(o) = order.as_mut() else { return 0.0 };
    if o.remaining <= 0.0 {
        return 0.0;
    }
    let through = if bid_side { tr.px < o.px } else { tr.px > o.px };
    let q = if through {
        tr.qty.min(o.remaining)
    } else if same_px(tr.px, o.px) {
        let eat = o.queue.min(tr.qty);
        o.queue -= eat;
        (tr.qty - eat).min(o.remaining)
    } else {
        0.0
    };
    o.remaining -= q;
    q
}

/// Simulates the touch quoter over the window. Books and trades must each be
/// sorted by time; at equal timestamps the trade is applied first (it traded
/// against the previous book).
#[must_use]
pub fn simulate_fills(books: &[BookSnap], trades: &[Trade], p: &SimParams) -> Vec<Fill> {
    let mut fills = Vec::new();
    let (mut bid, mut ask): (Option<Order>, Option<Order>) = (None, None);
    let mut ti = 0;
    for (bi, b) in books.iter().enumerate() {
        // Prints strictly before this snapshot act on the quotes set from the previous one.
        while ti < trades.len() && trades[ti].ts_ms <= b.ts_ms {
            let tr = &trades[ti];
            ti += 1;
            if bi == 0 {
                continue;
            }
            let Some(mid) = mid_at(&books[..bi], tr.ts_ms) else { continue };
            let bid_side = !tr.taker_buy;
            let order = if bid_side { &mut bid } else { &mut ask };
            let px = order.map_or(0.0, |o| o.px);
            let q = hit(order, tr, bid_side);
            if q > 0.0 {
                fills.push(Fill { ts_ms: tr.ts_ms, sign: if bid_side { 1.0 } else { -1.0 }, px, qty: q, mid });
            }
        }
        if b.mid().is_some() {
            requote(&mut bid, &b.bids, p.quote_usd);
            requote(&mut ask, &b.asks, p.quote_usd);
        } else {
            bid = None;
            ask = None;
        }
    }
    fills
}

fn horizon(fills: &[Fill], books: &[BookSnap], h_ms: i64) -> HorizonSums {
    let end = books.last().map_or(i64::MIN, |b| b.ts_ms);
    let mut s = HorizonSums::default();
    for f in fills.iter().filter(|f| f.ts_ms + h_ms <= end) {
        let Some(m) = mid_at(books, f.ts_ms + h_ms) else { continue };
        let w = f.notional();
        let mk = f.markout_bps(m);
        s.w += w;
        s.markout += mk * w;
        s.realized += (f.edge_bps() + mk) * w;
    }
    s
}

/// All metrics of one window. `books` / `trades` sorted by time; trades
/// outside `[books.first, books.last]` count for volume only if inside
/// `[t0, t1]`.
#[must_use]
pub fn compute(books: &[BookSnap], trades: &[Trade], t0: i64, t1: i64, p: &SimParams) -> WindowMetrics {
    let spreads: Vec<f64> = books.iter().filter_map(BookSnap::spread_bps).collect();
    let d10: Vec<f64> = books.iter().filter_map(|b| b.depth_usd(10.0)).collect();
    let d50: Vec<f64> = books.iter().filter_map(|b| b.depth_usd(50.0)).collect();
    let in_win: Vec<&Trade> = trades.iter().filter(|t| t.ts_ms >= t0 && t.ts_ms <= t1).collect();
    let fills = simulate_fills(books, trades, p);
    WindowMetrics {
        window_s: ((t1 - t0).max(0) as f64) / 1000.0,
        n_books: books.len() as u32,
        n_trades: in_win.len() as u32,
        volume_usd: in_win.iter().map(|t| t.px * t.qty).sum(),
        spread_med_bps: median(&spreads),
        spread_mean_bps: (!spreads.is_empty()).then(|| spreads.iter().sum::<f64>() / spreads.len() as f64),
        tick_bps: tick_bps(books),
        depth10_usd: median(&d10),
        depth50_usd: median(&d50),
        vol_1h_bps: vol_1h_bps(books),
        last_mid: books.iter().rev().find_map(BookSnap::mid),
        n_fills: fills.len() as u32,
        fill_usd: fills.iter().map(Fill::notional).sum(),
        edge_sum: fills.iter().map(|f| f.edge_bps() * f.notional()).sum(),
        h5: horizon(&fills, books, H5_MS),
        h30: horizon(&fills, books, H30_MS),
        fee_bps: p.fee_bps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6 * (1.0 + a.abs().max(b.abs()))
    }

    fn book(ts: i64, bid: f64, bq: f64, ask: f64, aq: f64) -> BookSnap {
        BookSnap { ts_ms: ts, bids: vec![(bid, bq), (bid - 1.0, 100.0)], asks: vec![(ask, aq), (ask + 1.0, 100.0)] }
    }

    fn tr(ts: i64, px: f64, qty: f64, taker_buy: bool) -> Trade {
        Trade { ts_ms: ts, px, qty, taker_buy }
    }

    const P: SimParams = SimParams { quote_usd: 1000.0, fee_bps: 10.0 };

    #[test]
    fn book_basics() {
        let b = BookSnap { ts_ms: 0, bids: vec![(99.0, 1.0), (98.0, 2.0), (90.0, 5.0)], asks: vec![(101.0, 1.0), (110.0, 3.0)] };
        assert!(close(b.mid().unwrap(), 100.0));
        assert!(close(b.spread_bps().unwrap(), 200.0));
        // 10 bps band: nothing (touch is 100 bps away); 250 bps: 99 + 98*2 + 101
        assert!(close(b.depth_usd(10.0).unwrap(), 0.0));
        assert!(close(b.depth_usd(250.0).unwrap(), 99.0 + 196.0 + 101.0));
        let crossed = BookSnap { ts_ms: 0, bids: vec![(101.0, 1.0)], asks: vec![(100.0, 1.0)] };
        assert!(crossed.mid().is_none());
        assert!(close(median(&[3.0, 1.0, 2.0]).unwrap(), 2.0));
        assert!(close(median(&[4.0, 1.0, 2.0, 3.0]).unwrap(), 2.5));
        assert!(median(&[]).is_none());
    }

    #[test]
    fn print_at_our_price_eats_the_queue_first() {
        // touch bid 100 with 5 ahead of us; our order = 1000 / 100 = 10 units
        let books = vec![book(0, 100.0, 5.0, 102.0, 5.0), book(1000, 100.0, 5.0, 102.0, 5.0), book(10_000, 100.0, 5.0, 102.0, 5.0)];
        let trades = vec![tr(500, 100.0, 3.0, false), tr(600, 100.0, 4.0, false)];
        let f = simulate_fills(&books, &trades, &P);
        // first print: queue 5 -> 2, no fill; second: eats 2, fills 2
        assert_eq!(f.len(), 1);
        assert!(close(f[0].qty, 2.0));
        assert!(close(f[0].px, 100.0));
        assert!(close(f[0].sign, 1.0));
        assert!(close(f[0].edge_bps(), 1e4 / 101.0)); // mid 101, bought at 100
    }

    #[test]
    fn through_print_fills_up_to_its_size_and_our_remaining() {
        let books = vec![book(0, 100.0, 50.0, 102.0, 50.0), book(5_000, 100.0, 50.0, 102.0, 50.0)];
        // taker buy through our ask 102: fills min(3, 1000/102)
        let f = simulate_fills(&books, &[tr(100, 103.0, 3.0, true)], &P);
        assert_eq!(f.len(), 1);
        assert!(close(f[0].qty, 3.0) && close(f[0].px, 102.0) && close(f[0].sign, -1.0));
        // a huge sweep fills at most the order
        let f = simulate_fills(&books, &[tr(100, 99.0, 1e6, false)], &P);
        assert!(close(f[0].qty, 10.0));
        // after the full fill nothing more until the next snapshot re-quotes
        let f = simulate_fills(&books, &[tr(100, 99.0, 1e6, false), tr(200, 99.0, 1e6, false)], &P);
        assert_eq!(f.len(), 1);
        // prints that do not reach our price do nothing
        let f = simulate_fills(&books, &[tr(100, 101.0, 5.0, false), tr(150, 101.0, 5.0, true)], &P);
        assert!(f.is_empty());
    }

    #[test]
    fn queue_shrinks_with_the_level_and_resets_on_a_new_touch() {
        let books = vec![
            book(0, 100.0, 50.0, 102.0, 50.0),
            book(1000, 100.0, 4.0, 102.0, 50.0),   // level shrank: queue 50 -> 4
            book(2000, 100.5, 7.0, 102.0, 50.0),   // new touch: re-join behind 7
            book(30_000, 100.5, 7.0, 102.0, 50.0),
        ];
        let trades = vec![tr(1500, 100.0, 6.0, false), tr(2500, 100.5, 8.0, false)];
        let f = simulate_fills(&books, &trades, &P);
        assert_eq!(f.len(), 2);
        assert!(close(f[0].qty, 2.0) && close(f[0].px, 100.0));
        assert!(close(f[1].qty, 1.0) && close(f[1].px, 100.5));
    }

    #[test]
    fn trades_before_the_first_book_and_one_sided_books_do_not_fill() {
        let books = vec![
            book(1000, 100.0, 1.0, 102.0, 1.0),
            BookSnap { ts_ms: 2000, bids: vec![], asks: vec![(102.0, 1.0)] },
            book(9000, 100.0, 1.0, 102.0, 1.0),
        ];
        let trades = vec![tr(500, 99.0, 5.0, false), tr(2500, 99.0, 5.0, false)];
        assert!(simulate_fills(&books, &trades, &P).is_empty());
    }

    #[test]
    fn markout_and_net_signs_for_both_sides() {
        // bid filled at 100 (mid 101); 5 s later mid 100.5 (adverse for a buyer), 30 s later 102 (favourable)
        let books = vec![
            book(0, 100.0, 0.0, 102.0, 0.0),
            book(1000, 100.0, 0.0, 102.0, 0.0),
            book(6000, 99.5, 0.0, 101.5, 0.0),
            book(31_000, 101.0, 0.0, 103.0, 0.0),
            book(40_000, 101.0, 0.0, 103.0, 0.0),
        ];
        let m = compute(&books, &[tr(1000, 100.0, 1.0, false)], 0, 40_000, &P);
        assert_eq!(m.n_fills, 1);
        let edge = (101.0 - 100.0) / 101.0 * 1e4;
        let mk5 = (100.5 - 101.0) / 101.0 * 1e4;
        let mk30 = (102.0 - 101.0) / 101.0 * 1e4;
        assert!(close(m.edge_bps().unwrap(), edge));
        assert!(close(m.h5.markout_bps().unwrap(), mk5));
        assert!(close(m.h30.markout_bps().unwrap(), mk30));
        assert!(close(m.h5.net_bps(10.0).unwrap(), edge + mk5 - 10.0));
        assert!(close(m.h30.net_bps(10.0).unwrap(), edge + mk30 - 10.0));
        // the ask side: lifted at 102 (mid 101), mid falls to 100.5 at 5 s = favourable for a seller
        let m = compute(&books, &[tr(1000, 102.0, 1.0, true)], 0, 40_000, &P);
        assert!(close(m.edge_bps().unwrap(), edge));
        assert!(close(m.h5.markout_bps().unwrap(), -mk5));
    }

    #[test]
    fn horizon_past_the_window_end_is_dropped() {
        let books = vec![book(0, 100.0, 0.0, 102.0, 0.0), book(10_000, 100.0, 0.0, 102.0, 0.0)];
        let m = compute(&books, &[tr(2000, 99.0, 1.0, false), tr(7000, 103.0, 1.0, true)], 0, 10_000, &P);
        assert_eq!(m.n_fills, 2);
        // the second fill's 5 s horizon ends at 12 s > 10 s
        assert!(close(m.h5.w, 100.0));
        assert!(close(m.h30.w, 0.0));
        assert_eq!(m.h30.net_bps(10.0), None);
    }

    #[test]
    fn fills_never_exceed_market_volume() {
        let books: Vec<BookSnap> = (0..60).map(|i| book(i * 1000, 100.0, 0.5, 102.0, 0.5)).collect();
        let trades: Vec<Trade> = (0..200).map(|i| tr(i * 290 + 10, if i % 2 == 0 { 100.0 } else { 102.0 }, 0.7, i % 2 == 1)).collect();
        let m = compute(&books, &trades, 0, 59_000, &P);
        assert!(m.n_fills > 0);
        assert!(m.fill_usd <= m.volume_usd + 1e-9, "{} > {}", m.fill_usd, m.volume_usd);
    }

    #[test]
    fn window_stats() {
        let books: Vec<BookSnap> = (0..=120).map(|i| book(i * 1000, 100.0, 1.0, 100.2, 2.0)).collect();
        let m = compute(&books, &[tr(5000, 100.1, 10.0, true)], 0, 120_000, &P);
        assert!(close(m.window_s, 120.0));
        assert_eq!(m.n_books, 121);
        assert_eq!(m.n_trades, 1);
        assert!(close(m.volume_usd, 1001.0));
        assert!(close(m.spread_med_bps.unwrap(), 0.2 / 100.1 * 1e4));
        // depth within 10 bps of 100.1: both touches (100 is 9.99 bps away)
        assert!(close(m.depth10_usd.unwrap(), 100.0 + 200.4));
        assert!(close(m.tick_bps.unwrap(), 0.2 / 100.1 * 1e4));
        // constant mid -> zero volatility
        assert!(close(m.vol_1h_bps.unwrap(), 0.0));
        assert_eq!(m.n_fills, 0); // the print was inside the spread
    }

    #[test]
    fn volatility_scales_to_one_hour() {
        // mid alternates +-10 bps (ln) every 10 s over 60 s: 6 returns of 10 bps
        let up = 100.0 * (10.0f64 / 1e4).exp();
        let books: Vec<BookSnap> = (0..=6)
            .map(|i| {
                let m = if i % 2 == 0 { 100.0 } else { up };
                book(i * 10_000, m - 0.01, 1.0, m + 0.01, 1.0)
            })
            .collect();
        let v = vol_1h_bps(&books).unwrap();
        assert!(close(v, (6.0 * 100.0 / 60.0 * 3600.0f64).sqrt()), "{v}");
    }
}
