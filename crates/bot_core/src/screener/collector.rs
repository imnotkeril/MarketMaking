//! S6 screener collector: per venue, a universe refresh (every 30 min), the
//! venue clock offset, listing-age lookups and K concurrent sampling slots.
//! A slot polls one coin's depth (~1 s) and trades (~2 s) for one window,
//! then the window metrics go to `scr_samples` and the slot takes the next
//! coin from the scheduler (new listings first, then least recently sampled).
//! Public GET endpoints only; load is bounded by `slots` and the poll periods.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use dashboard_api::serializers::{ScrSlotDto, ScrVenueStatusDto};
use serde::Deserialize;
use sqlx::PgPool;
use tokio::task::JoinSet;
use tokio::time::{interval, Instant, MissedTickBehavior};
use tracing::{info, warn};

use super::metrics::{compute, BookSnap, SimParams, Trade};
use super::store::{self, CoinRow, KnownCoin, SampleRow};
use super::venues::{eligible, CoinInfo, HttpError, TradeCursor, Venue, VenueClient};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueCfg {
    pub enabled: bool,
    /// Coins sampled at the same time.
    pub slots: usize,
    /// 24 h quote volume floor for a candidate, USDT.
    pub min_vol_24h_usd: f64,
    /// Candidates kept (by 24 h volume).
    pub max_candidates: usize,
    /// Maker fee used when the venue publishes none (or `use_venue_fee` is off), bps.
    pub default_fee_bps: f64,
    /// Use the per-pair maker fee from the venue's symbols endpoint when present.
    pub use_venue_fee: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectorCfg {
    pub window_s: u64,
    pub quote_usd: f64,
    pub book_every_ms: u64,
    pub trades_every_ms: u64,
    pub universe_every_s: u64,
    pub rollup_every_s: u64,
    /// A coin listed within this many days is a new listing (sampled first).
    pub new_listing_days: f64,
    /// A new listing is re-sampled once this many hours passed since its last window.
    pub new_resample_h: f64,
    /// Seconds between listing-age lookups (daily candles) per venue.
    pub listing_lookup_every_s: u64,
    pub gate: VenueCfg,
    pub mexc: VenueCfg,
    pub binance: VenueCfg,
}

impl CollectorCfg {
    #[must_use]
    pub fn venue(&self, v: Venue) -> &VenueCfg {
        match v {
            Venue::Gate => &self.gate,
            Venue::Mexc => &self.mexc,
            Venue::Binance => &self.binance,
        }
    }

    /// Sanity bounds so a config typo cannot hammer a venue.
    pub fn validate(&self) -> Result<(), String> {
        if self.window_s < 60 || self.window_s > 3600 {
            return Err("collector.window_s must be 60..=3600".into());
        }
        if self.book_every_ms < 500 || self.trades_every_ms < 1000 {
            return Err("collector: book_every_ms >= 500 and trades_every_ms >= 1000".into());
        }
        if self.quote_usd <= 0.0 {
            return Err("collector.quote_usd must be > 0".into());
        }
        for v in Venue::ALL {
            if self.venue(v).slots > 12 {
                return Err(format!("collector.{v}.slots must be <= 12"));
            }
        }
        Ok(())
    }
}

/// A coin the scheduler may sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub symbol: String,
    pub native: String,
    pub vol_24h_usd: f64,
    pub fee_bps: f64,
    pub listed_at_ms: Option<i64>,
}

/// Picks the next coin: (0) new listings not sampled for `new_resample_h`,
/// (1) never sampled, (2) the least recently sampled; ties by 24 h volume.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn pick_next(
    cands: &[Candidate],
    last_sampled_ms: &HashMap<String, i64>,
    active: &HashSet<String>,
    now_ms: i64,
    new_days: f64,
    new_resample_h: f64,
) -> Option<usize> {
    let key = |c: &Candidate| -> (u8, i64, i64) {
        let last = last_sampled_ms.get(&c.symbol).copied();
        let is_new = c.listed_at_ms.is_some_and(|t| (now_ms - t) as f64 <= new_days * 86_400_000.0);
        let stale_new = last.is_none_or(|l| (now_ms - l) as f64 >= new_resample_h * 3_600_000.0);
        let tier = if is_new && stale_new {
            0
        } else if last.is_none() {
            1
        } else {
            2
        };
        // lower is better: tier, then oldest sample, then larger volume
        (tier, last.unwrap_or(i64::MIN), -(c.vol_24h_usd as i64))
    };
    cands.iter().enumerate().filter(|(_, c)| !active.contains(&c.symbol)).min_by_key(|(_, c)| key(c)).map(|(i, _)| i)
}

/// Universe -> candidates: eligible pairs, top `max_candidates` by volume.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn select_candidates(venue: Venue, coins: &[CoinInfo], cfg: &VenueCfg, listed: &HashMap<String, i64>) -> Vec<Candidate> {
    let mut v: Vec<Candidate> = coins
        .iter()
        .filter(|c| eligible(c, cfg.min_vol_24h_usd))
        .map(|c| {
            let symbol = c.symbol();
            Candidate {
                native: venue.native(&c.base, &c.quote),
                vol_24h_usd: c.vol_24h_usd,
                fee_bps: if cfg.use_venue_fee { c.maker_fee_bps.unwrap_or(cfg.default_fee_bps) } else { cfg.default_fee_bps },
                listed_at_ms: c.listed_at_ms.or_else(|| listed.get(&symbol).copied()),
                symbol,
            }
        })
        .collect();
    v.sort_by(|a, b| b.vol_24h_usd.total_cmp(&a.vol_24h_usd));
    v.truncate(cfg.max_candidates);
    v
}

/// Progress of a running window (read by the status snapshot).
#[derive(Debug, Default)]
pub struct SlotProgress {
    pub n_books: AtomicU32,
    pub n_trades: AtomicU32,
}

/// What a finished window returns.
#[derive(Debug)]
pub struct WindowData {
    pub books: Vec<BookSnap>,
    pub trades: Vec<Trade>,
    pub t0_ms: i64,
    pub t1_ms: i64,
    pub lost: bool,
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Polls one coin for `window_s`. Book times are the venue's when it reports
/// one, else local receive time + `offset_ms`; trades carry venue time.
///
/// # Errors
/// Immediately on a rate-limit answer; after 20 other failed requests.
pub async fn sample_window(
    client: &VenueClient,
    native: &str,
    cfg: &CollectorCfg,
    offset_ms: i64,
    progress: &SlotProgress,
) -> Result<WindowData, HttpError> {
    let t0 = now_ms() + offset_ms;
    let deadline = Instant::now() + Duration::from_secs(cfg.window_s);
    let mut book_tick = interval(Duration::from_millis(cfg.book_every_ms));
    let mut trade_tick = interval(Duration::from_millis(cfg.trades_every_ms));
    book_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    trade_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let (mut books, mut trades) = (Vec::new(), Vec::new());
    let mut cursor = TradeCursor::default();
    let (mut lost, mut failures) = (false, 0u32);
    let mut fail = |e: HttpError| -> Result<(), HttpError> {
        if e.is_rate_limit() {
            return Err(e);
        }
        failures += 1;
        if failures >= 20 {
            return Err(e);
        }
        Ok(())
    };
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => break,
            _ = book_tick.tick() => match client.book(native).await {
                Ok((mut b, venue_ts)) => {
                    b.ts_ms = venue_ts.unwrap_or_else(|| now_ms() + offset_ms);
                    books.push(b);
                    progress.n_books.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => fail(e)?,
            },
            _ = trade_tick.tick() => match client.trades(native, cursor.last_id()).await {
                Ok(raw) => {
                    let first = cursor.last_id().is_none() && trades.is_empty();
                    let (new, gap) = cursor.take_new(raw, client.venue.trade_limit());
                    // the first page reaches back before the window: not a gap
                    lost |= gap && !first;
                    let n = trades.len();
                    trades.extend(new.into_iter().filter(|t| t.ts_ms >= t0));
                    progress.n_trades.fetch_add((trades.len() - n) as u32, Ordering::Relaxed);
                }
                Err(e) => fail(e)?,
            },
        }
    }
    books.sort_by_key(|b| b.ts_ms);
    books.dedup_by_key(|b| b.ts_ms);
    trades.sort_by_key(|t| t.ts_ms);
    let t1 = books.last().map_or(now_ms() + offset_ms, |b| b.ts_ms);
    Ok(WindowData { books, trades, t0_ms: t0, t1_ms: t1, lost })
}

/// Venue clock minus host clock (midpoint of the request), ms.
async fn clock_offset(client: &VenueClient) -> Result<i64, HttpError> {
    let sent = now_ms();
    let server = client.server_time().await?;
    let recv = now_ms();
    Ok(server - i64::midpoint(sent, recv))
}

fn ms_to_dt(ms: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms).single()
}

struct Active {
    symbol: String,
    started: DateTime<Utc>,
    progress: Arc<SlotProgress>,
}

type SampleResult = (Candidate, DateTime<Utc>, Result<WindowData, HttpError>);

/// Runs one venue forever.
#[allow(clippy::too_many_lines)]
pub async fn run_venue(
    venue: Venue,
    cfg: Arc<CollectorCfg>,
    pool: Option<PgPool>,
    run_id: String,
    status: Arc<Mutex<ScrVenueStatusDto>>,
) {
    let vcfg = cfg.venue(venue).clone();
    let client = match VenueClient::new(venue) {
        Ok(c) => c,
        Err(e) => {
            warn!(%venue, error = %e, "http client failed; venue disabled");
            return;
        }
    };
    let mut known: HashMap<String, KnownCoin> = match &pool {
        Some(p) => store::known_coins(p, venue).await.unwrap_or_else(|e| {
            warn!(%venue, error = %e, "known coins load failed");
            HashMap::new()
        }),
        None => HashMap::new(),
    };
    let mut last_sampled: HashMap<String, i64> =
        known.iter().filter_map(|(s, k)| k.last_sampled.map(|t| (s.clone(), t.timestamp_millis()))).collect();
    let mut listed: HashMap<String, i64> =
        known.iter().filter_map(|(s, k)| k.listed_at.map(|t| (s.clone(), t.timestamp_millis()))).collect();
    let mut cands: Vec<Candidate> = Vec::new();
    let mut lookup: VecDeque<(String, String)> = VecDeque::new();
    let mut offset_ms: i64 = 0;
    let mut backoff_until: Option<Instant> = None;
    let mut active: Vec<Active> = Vec::new();
    let mut tasks: JoinSet<SampleResult> = JoinSet::new();

    let mut universe_tick = interval(Duration::from_secs(cfg.universe_every_s));
    let mut lookup_tick = interval(Duration::from_secs(cfg.listing_lookup_every_s.max(1)));
    let mut status_tick = interval(Duration::from_secs(1));
    for t in [&mut universe_tick, &mut lookup_tick, &mut status_tick] {
        t.set_missed_tick_behavior(MissedTickBehavior::Skip);
    }
    {
        let mut s = status.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.venue = venue.as_str().to_string();
        s.default_fee_bps = vcfg.default_fee_bps;
    }
    let note_err = |status: &Arc<Mutex<ScrVenueStatusDto>>, msg: String| {
        let mut s = status.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.errors += 1;
        s.last_error = Some(format!("{} {msg}", Utc::now().format("%H:%M:%S")));
    };

    info!(%venue, slots = vcfg.slots, "screener venue started");
    loop {
        // fill free slots
        let blocked = backoff_until.is_some_and(|t| Instant::now() < t);
        while !blocked && active.len() < vcfg.slots && !cands.is_empty() {
            let busy: HashSet<String> = active.iter().map(|a| a.symbol.clone()).collect();
            let Some(i) = pick_next(&cands, &last_sampled, &busy, now_ms(), cfg.new_listing_days, cfg.new_resample_h) else { break };
            let c = cands[i].clone();
            let progress = Arc::new(SlotProgress::default());
            let started = Utc::now();
            active.push(Active { symbol: c.symbol.clone(), started, progress: Arc::clone(&progress) });
            // mark now so a restart or a failure does not pick it again at once
            last_sampled.insert(c.symbol.clone(), now_ms());
            let (client, cfg) = (client.clone(), Arc::clone(&cfg));
            tasks.spawn(async move {
                let r = sample_window(&client, &c.native, &cfg, offset_ms, &progress).await;
                (c, started, r)
            });
        }

        tokio::select! {
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                let Ok((c, started, r)) = done else { continue };
                active.retain(|a| a.symbol != c.symbol);
                match r {
                    Ok(w) => {
                        let m = compute(&w.books, &w.trades, w.t0_ms, w.t1_ms, &SimParams { quote_usd: cfg.quote_usd, fee_bps: c.fee_bps });
                        if m.n_books < 10 {
                            note_err(&status, format!("{}: only {} books in the window", c.symbol, m.n_books));
                            continue;
                        }
                        let row = SampleRow {
                            venue,
                            symbol: c.symbol.clone(),
                            started_at: started,
                            ended_at: ms_to_dt(w.t1_ms).unwrap_or_else(Utc::now),
                            quote_usd: cfg.quote_usd,
                            trades_lost: w.lost,
                            m,
                        };
                        if let Some(p) = &pool {
                            if let Err(e) = store::insert_sample(p, &run_id, &row).await {
                                warn!(%venue, error = %e, "sample insert failed");
                            }
                        }
                        status.lock().unwrap_or_else(std::sync::PoisonError::into_inner).samples_done += 1;
                    }
                    Err(e) => {
                        if e.is_rate_limit() {
                            warn!(%venue, error = %e, "rate limited; backing off 120 s");
                            backoff_until = Some(Instant::now() + Duration::from_mins(2));
                        }
                        note_err(&status, format!("{}: {e}", c.symbol));
                    }
                }
            }
            _ = universe_tick.tick() => {
                if let Ok(o) = clock_offset(&client).await {
                    offset_ms = o;
                }
                match client.universe().await {
                    Ok(coins) => {
                        for c in &coins {
                            if let Some(t) = c.listed_at_ms {
                                listed.insert(c.symbol(), t);
                            }
                        }
                        cands = select_candidates(venue, &coins, &vcfg, &listed);
                        let cand_set: HashSet<&str> = cands.iter().map(|c| c.symbol.as_str()).collect();
                        let usdt: Vec<&CoinInfo> = coins.iter().filter(|c| c.quote == "USDT" && c.tradable && c.vol_24h_usd >= 1000.0).collect();
                        let rows: Vec<CoinRow> = usdt
                            .iter()
                            .map(|c| {
                                let symbol = c.symbol();
                                CoinRow {
                                    listed_at: c.listed_at_ms.and_then(ms_to_dt),
                                    listed_src: c.listed_at_ms.map(|_| "venue"),
                                    base: c.base.clone(),
                                    last_price: c.last,
                                    vol_24h_usd: c.vol_24h_usd,
                                    change_24h_pct: c.change_24h_pct,
                                    maker_fee_bps: if vcfg.use_venue_fee { c.maker_fee_bps.unwrap_or(vcfg.default_fee_bps) } else { vcfg.default_fee_bps },
                                    candidate: cand_set.contains(symbol.as_str()),
                                    symbol,
                                }
                            })
                            .collect();
                        if let Some(p) = &pool {
                            if let Err(e) = store::upsert_coins(p, venue, &rows).await {
                                warn!(%venue, error = %e, "coin upsert failed");
                            }
                        }
                        // listing-age lookups: candidates first, then the rest of the USDT pairs
                        if venue != Venue::Gate {
                            let queued: HashSet<String> = lookup.iter().map(|(s, _)| s.clone()).collect();
                            let mut todo: Vec<(String, String, bool, f64)> = usdt
                                .iter()
                                .map(|c| (c.symbol(), venue.native(&c.base, &c.quote), cand_set.contains(c.symbol().as_str()), c.vol_24h_usd))
                                .filter(|(s, _, _, _)| !listed.contains_key(s) && !queued.contains(s))
                                .collect();
                            todo.sort_by(|a, b| b.2.cmp(&a.2).then(b.3.total_cmp(&a.3)));
                            lookup.extend(todo.into_iter().map(|(s, n, _, _)| (s, n)));
                        }
                        for c in &usdt {
                            known.entry(c.symbol()).or_insert(KnownCoin { listed_at: None, first_seen: Utc::now(), last_sampled: None });
                        }
                        let new_ms = cfg.new_listing_days * 86_400_000.0;
                        let mut s = status.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        s.universe = usdt.len() as u32;
                        s.candidates = cands.len() as u32;
                        s.new_listings = cands.iter().filter(|c| c.listed_at_ms.is_some_and(|t| ((now_ms() - t) as f64) <= new_ms)).count() as u32;
                        s.last_universe = Some(Utc::now().to_rfc3339());
                        s.clock_offset_ms = Some(offset_ms);
                        info!(%venue, universe = usdt.len(), candidates = cands.len(), offset_ms, "universe refreshed");
                    }
                    Err(e) => {
                        if e.is_rate_limit() {
                            backoff_until = Some(Instant::now() + Duration::from_mins(2));
                        }
                        note_err(&status, format!("universe: {e}"));
                    }
                }
            }
            _ = lookup_tick.tick(), if !lookup.is_empty() && !blocked => {
                if let Some((symbol, native)) = lookup.pop_front() {
                    match client.first_day_ms(&native).await {
                        Ok(Some(t)) => {
                            listed.insert(symbol.clone(), t);
                            if let Some(c) = cands.iter_mut().find(|c| c.symbol == symbol) {
                                c.listed_at_ms = Some(t);
                            }
                            // >= 999 days of candles: the 1000-candle page did not reach the listing
                            let src = if (now_ms() - t) / 86_400_000 >= 999 { "kline_cap" } else { "kline" };
                            if let (Some(p), Some(at)) = (&pool, ms_to_dt(t)) {
                                if let Err(e) = store::set_listed(p, venue, &symbol, at, src).await {
                                    warn!(%venue, error = %e, "set_listed failed");
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            if e.is_rate_limit() {
                                backoff_until = Some(Instant::now() + Duration::from_mins(2));
                            }
                            note_err(&status, format!("klines {symbol}: {e}"));
                        }
                    }
                }
            }
            _ = status_tick.tick() => {
                let mut s = status.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                s.active = active
                    .iter()
                    .map(|a| ScrSlotDto {
                        symbol: a.symbol.clone(),
                        started_at: a.started.to_rfc3339(),
                        n_books: a.progress.n_books.load(Ordering::Relaxed),
                        n_trades: a.progress.n_trades.load(Ordering::Relaxed),
                    })
                    .collect();
                s.backoff_until = backoff_until
                    .filter(|t| Instant::now() < *t)
                    .map(|t| (Utc::now() + (t - Instant::now())).to_rfc3339());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(s: &str, vol: f64, listed: Option<i64>) -> Candidate {
        Candidate { symbol: s.into(), native: s.into(), vol_24h_usd: vol, fee_bps: 10.0, listed_at_ms: listed }
    }

    const H: i64 = 3_600_000;
    const D: i64 = 24 * H;

    #[test]
    fn scheduler_order() {
        let now = 100 * D;
        let cands = vec![
            cand("OLD_BIG", 1e7, Some(now - 500 * D)),
            cand("OLD_SMALL", 1e5, None),
            cand("NEW", 2e5, Some(now - 3 * D)),
            cand("SAMPLED", 5e6, None),
        ];
        let mut last = HashMap::from([("SAMPLED".to_string(), now - 10 * H)]);
        let mut busy = HashSet::new();
        let pick = |last: &HashMap<String, i64>, busy: &HashSet<String>| pick_next(&cands, last, busy, now, 14.0, 6.0).map(|i| cands[i].symbol.clone());
        // new listing first, then never-sampled by volume, then the oldest sample
        assert_eq!(pick(&last, &busy).as_deref(), Some("NEW"));
        last.insert("NEW".into(), now - H);
        assert_eq!(pick(&last, &busy).as_deref(), Some("OLD_BIG"));
        busy.insert("OLD_BIG".to_string());
        assert_eq!(pick(&last, &busy).as_deref(), Some("OLD_SMALL"));
        last.insert("OLD_SMALL".into(), now - 2 * H);
        last.insert("OLD_BIG".into(), now - 3 * H);
        busy.clear();
        // all sampled: SAMPLED (10 h ago) before OLD_BIG (3 h) before OLD_SMALL (2 h) before NEW (1 h, not stale)
        assert_eq!(pick(&last, &busy).as_deref(), Some("SAMPLED"));
        // the new listing comes back to tier 0 once its last window is >= 6 h old
        last.insert("NEW".into(), now - 7 * H);
        assert_eq!(pick(&last, &busy).as_deref(), Some("NEW"));
        let all: HashSet<String> = cands.iter().map(|c| c.symbol.clone()).collect();
        assert_eq!(pick(&last, &all), None);
    }

    #[test]
    fn candidates_filtered_ranked_and_priced() {
        let coin = |base: &str, vol: f64, fee: Option<f64>| CoinInfo {
            base: base.into(),
            quote: "USDT".into(),
            tradable: true,
            listed_at_ms: None,
            maker_fee_bps: fee,
            last: 1.0,
            vol_24h_usd: vol,
            change_24h_pct: 0.0,
        };
        let coins = vec![coin("A", 1e5, Some(0.0)), coin("B", 1e7, None), coin("C", 1e3, None), coin("USDC", 1e9, None), coin("D", 5e5, None)];
        let cfg = VenueCfg { enabled: true, slots: 2, min_vol_24h_usd: 5e4, max_candidates: 2, default_fee_bps: 10.0, use_venue_fee: true };
        let listed = HashMap::from([("D/USDT".to_string(), 42_i64)]);
        let c = select_candidates(Venue::Mexc, &coins, &cfg, &listed);
        assert_eq!(c.iter().map(|c| c.symbol.as_str()).collect::<Vec<_>>(), vec!["B/USDT", "D/USDT"]);
        assert_eq!(c[0].native, "BUSDT");
        assert_eq!(c[1].listed_at_ms, Some(42));
        let cfg = VenueCfg { max_candidates: 10, ..cfg };
        let c = select_candidates(Venue::Mexc, &coins, &cfg, &listed);
        let a = c.iter().find(|c| c.symbol == "A/USDT").expect("A");
        assert!(a.fee_bps.abs() < 1e-12, "venue fee used");
        let cfg = VenueCfg { use_venue_fee: false, ..cfg };
        let c = select_candidates(Venue::Mexc, &coins, &cfg, &listed);
        assert!((c.iter().find(|c| c.symbol == "A/USDT").expect("A").fee_bps - 10.0).abs() < 1e-12);
    }

    #[test]
    fn config_bounds() {
        let v = VenueCfg { enabled: true, slots: 4, min_vol_24h_usd: 0.0, max_candidates: 1, default_fee_bps: 0.0, use_venue_fee: false };
        let mut c = CollectorCfg {
            window_s: 600,
            quote_usd: 100.0,
            book_every_ms: 1000,
            trades_every_ms: 2000,
            universe_every_s: 1800,
            rollup_every_s: 300,
            new_listing_days: 14.0,
            new_resample_h: 6.0,
            listing_lookup_every_s: 3,
            gate: v.clone(),
            mexc: v.clone(),
            binance: v,
        };
        assert!(c.validate().is_ok());
        c.book_every_ms = 100;
        assert!(c.validate().is_err());
        c.book_every_ms = 1000;
        c.gate.slots = 50;
        assert!(c.validate().is_err());
    }
}
