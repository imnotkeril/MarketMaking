//! `pm_bot` engine (S5-A01): one task owning every market's book, paper
//! quotes, inventory, guard and rewards accrual. Inputs: WS events, selector
//! results, a 1 s tick. Outputs: store rows, the dashboard state (watch) and
//! encoded WS frames (broadcast). Paper only: quotes live in [`PaperQuotes`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use dashboard_api::polymarket::encode;
use dashboard_api::serializers::{
    PmCandidateDto, PmEventDto, PmFillDto, PmLevelDto, PmMarketDto, PmQuoteDto, PmStateDto, PmTotalsDto, PmWsOut,
};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{info, warn};

use super::book::YesBook;
use super::connector::{
    parse_market_tokens, parse_resolution, Resolution, RestClient, WsEvent, WsIn, MAX_RESOLUTION_IDS,
};
use super::paper::{PaperFill, PaperOrder, PaperQuotes};
use super::rewards::{accrual, qmin, score_side, share, Sampler};
use super::selector::{estimate, reject_reason, select, Candidate, SelectorConfig};
use super::store::{Position, Restored, Row};
use super::strategy::{
    cost_after_fill, targets_why, worst_loss, Blocks, Guard, GuardTrigger, InvState, PullReason, SideBlock, StrategyConfig, Target,
    Targets,
};
use super::types::{to_yes, BookSide, PmMarket, YesTrade};

/// Engine settings (`config/polymarket.yaml` sections `strategy`, `selector`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    #[serde(default)]
    pub strategy: StrategyConfig,
    #[serde(default)]
    pub selector: SelectorConfig,
    /// Pages of 500 read from the rewards listing per selection.
    #[serde(default = "default_max_pages")]
    pub max_pages: usize,
    /// Cadence of `pm_book` snapshots, seconds.
    #[serde(default = "default_book_every_s")]
    pub book_every_s: i64,
}

fn default_max_pages() -> usize {
    60
}

fn default_book_every_s() -> i64 {
    10
}

fn f(d: Decimal) -> f64 {
    d.to_f64().unwrap_or(0.0)
}

fn ts(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_else(Utc::now)
}

/// Per-market paper state.
#[derive(Debug)]
pub struct MarketState {
    pub m: PmMarket,
    pub book: YesBook,
    pub quotes: PaperQuotes,
    guard: Guard,
    sampler: Sampler,
    /// YES shares (> 0 long YES, < 0 long NO).
    pub inv: Decimal,
    pub cash: Decimal,
    /// USD paid for the open position (PM-03 `cap_mode: cost`).
    pub cost: Decimal,
    pub rewards_usd: f64,
    last_share: f64,
    share_sum: f64,
    samples: u64,
    fills: u64,
    prints: u64,
    last_print_ms: Option<i64>,
    last_mid: Option<Decimal>,
    pull: Option<PullReason>,
}

impl MarketState {
    fn new(m: PmMarket, seed: u64) -> Self {
        Self {
            m,
            book: YesBook::default(),
            quotes: PaperQuotes::default(),
            guard: Guard::default(),
            sampler: Sampler::new(seed),
            inv: Decimal::ZERO,
            cash: Decimal::ZERO,
            cost: Decimal::ZERO,
            rewards_usd: 0.0,
            last_share: 0.0,
            share_sum: 0.0,
            samples: 0,
            fills: 0,
            prints: 0,
            last_print_ms: None,
            last_mid: None,
            pull: None,
        }
    }

    fn mark(&self) -> Option<Decimal> {
        self.book.mid().or(self.last_mid)
    }

    /// The state a restart carries over (PM-04).
    #[must_use]
    pub fn position(&self) -> Position {
        Position { inv: self.inv, cost: self.cost, cash: self.cash }
    }

    /// cash + inventory x mid (0 inventory -> cash). With no mid at all (a restart before the first
    /// book, none recorded) the position counts at its cost: long = cost, short = cost + inv.
    pub fn trade_pnl(&self) -> f64 {
        let value = self.mark().map_or_else(|| self.cost + self.inv.min(Decimal::ZERO), |m| self.inv * m);
        f(self.cash + value)
    }

    pub fn worst_loss(&self) -> f64 {
        worst_loss(f(self.inv), self.mark().map_or(0.5, f))
    }

    fn mean_share(&self) -> f64 {
        if self.samples == 0 {
            0.0
        } else {
            self.share_sum / self.samples as f64
        }
    }
}

fn seed_of(s: &str) -> u64 {
    // FNV-1a: a stable per-market sampler seed.
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

pub struct Engine {
    cfg: EngineConfig,
    run_id: String,
    started_at: DateTime<Utc>,
    pub markets: BTreeMap<String, MarketState>,
    /// token id -> (condition id, is YES).
    tokens: HashMap<String, (String, bool)>,
    candidates: Vec<PmCandidateDto>,
    last_selection: Option<DateTime<Utc>>,
    ws_connected: bool,
    store: Option<mpsc::Sender<Row>>,
    state_tx: watch::Sender<Arc<PmStateDto>>,
    out_tx: broadcast::Sender<Arc<Vec<u8>>>,
    assets_tx: watch::Sender<Vec<String>>,
    last_book_ms: i64,
    last_pnl_ms: i64,
    /// Recorded mids per condition id, taken when the market first appears (`seed_trend`).
    trend_seeds: HashMap<String, Vec<(i64, f64)>>,
    /// Carried positions per condition id whose market is not known yet (`await_listing`).
    unlisted: HashMap<String, Position>,
    reward_seeds: HashMap<String, f64>,
    /// PM-07: markets settled by this process (never taken up again) and what they leave in the run's totals.
    settled: HashSet<String>,
    settled_rewards: f64,
    settled_trade_pnl: f64,
    settled_fills: u64,
    /// Why a position is still open, per market: each reason is logged once.
    unsettled: HashMap<String, HashSet<String>>,
    /// Settlement rows the full store channel did not take; offered again every tick.
    unsent: Vec<Row>,
}

impl Engine {
    #[must_use]
    pub fn new(
        cfg: EngineConfig,
        run_id: String,
        store: Option<mpsc::Sender<Row>>,
        state_tx: watch::Sender<Arc<PmStateDto>>,
        out_tx: broadcast::Sender<Arc<Vec<u8>>>,
        assets_tx: watch::Sender<Vec<String>>,
    ) -> Self {
        Self {
            cfg,
            run_id,
            started_at: Utc::now(),
            markets: BTreeMap::new(),
            tokens: HashMap::new(),
            candidates: Vec::new(),
            last_selection: None,
            ws_connected: false,
            store,
            state_tx,
            out_tx,
            assets_tx,
            last_book_ms: 0,
            last_pnl_ms: 0,
            trend_seeds: HashMap::new(),
            unlisted: HashMap::new(),
            reward_seeds: HashMap::new(),
            settled: HashSet::new(),
            settled_rewards: 0.0,
            settled_trade_pnl: 0.0,
            settled_fills: 0,
            unsettled: HashMap::new(),
            unsent: Vec::new(),
        }
    }

    /// Recorded mid history for the trend guard of markets still to come. Call
    /// before [`Engine::restore`] and the first selection.
    pub fn seed_trend(&mut self, seeds: HashMap<String, Vec<(i64, f64)>>) {
        self.trend_seeds = seeds;
    }

    /// PM-06: rewards of the carried positions. Call before [`Engine::restore`] and the first selection.
    pub fn seed_rewards(&mut self, rewards: HashMap<String, f64>) {
        self.reward_seeds = rewards;
    }

    fn new_state(&mut self, m: PmMarket) -> MarketState {
        let id = m.condition_id.clone();
        let mut s = MarketState::new(m, seed_of(&id));
        if let Some(samples) = self.trend_seeds.remove(&id) {
            s.guard.seed_trend(&samples, &self.cfg.strategy);
        }
        // Once: a market let go and picked up again starts from nothing, like its cash.
        if let Some(usd) = self.reward_seeds.remove(&id) {
            s.rewards_usd = usd;
        }
        s
    }

    fn row(&self, r: Row) {
        if let Some(tx) = &self.store {
            if tx.try_send(r).is_err() {
                warn!("pm store channel full or closed; row dropped");
            }
        }
    }

    fn send_ws(&self, msg: &PmWsOut) {
        if let Some(bytes) = encode(msg) {
            let _ = self.out_tx.send(bytes);
        }
    }

    fn event(&self, now_ms: i64, cond: &str, kind: &str, detail: String) {
        self.announce(now_ms, cond, kind, &detail);
        self.row(Row::Event { ts: ts(now_ms), cond: cond.to_string(), kind: kind.to_string(), detail });
    }

    /// Log line and dashboard message of an event; the stored row is the caller's.
    fn announce(&self, now_ms: i64, cond: &str, kind: &str, detail: &str) {
        let question = self.markets.get(cond).map(|s| s.m.question.clone()).unwrap_or_default();
        info!(market = %question, kind, %detail, "pm event");
        self.send_ws(&PmWsOut::PmEvent(PmEventDto {
            timestamp: ts(now_ms).to_rfc3339(),
            condition_id: cond.to_string(),
            question,
            kind: kind.to_string(),
            detail: detail.to_string(),
        }));
    }

    /// A row that must reach the writer: kept when the channel is full.
    fn row_kept(&mut self, r: Row) {
        if let Some(tx) = &self.store {
            if let Err(e) = tx.try_send(r) {
                warn!("pm store channel full or closed; settlement row kept");
                self.unsent.push(e.into_inner());
            }
        }
    }

    /// Hands over what the store channel has not taken yet. Call before dropping the engine.
    pub async fn close(self) {
        if let Some(tx) = self.store {
            for r in self.unsent {
                if tx.send(r).await.is_err() {
                    warn!("pm store writer gone; a settlement was not stored (the next start asks again)");
                    break;
                }
            }
        }
    }

    // ---- inputs -----------------------------------------------------------

    pub fn on_ws(&mut self, msg: WsIn) {
        match msg {
            WsIn::Connected => {
                self.ws_connected = true;
                self.event(Utc::now().timestamp_millis(), "", "ws", "connected; waiting for book snapshots".into());
            }
            WsIn::Disconnected => {
                self.ws_connected = false;
                let now = Utc::now().timestamp_millis();
                let ids: Vec<String> = self.markets.keys().cloned().collect();
                for id in &ids {
                    if let Some(s) = self.markets.get_mut(id) {
                        s.last_mid = s.book.mid().or(s.last_mid);
                        s.book.clear();
                    }
                    self.requote(id, now);
                }
                self.event(now, "", "ws", "disconnected; all quotes pulled".into());
            }
            WsIn::Event { ev, rx_ms } => self.on_event(ev, rx_ms),
        }
    }

    fn on_event(&mut self, ev: WsEvent, now: i64) {
        let asset = match &ev {
            WsEvent::Book { asset_id, .. }
            | WsEvent::PriceChange { asset_id, .. }
            | WsEvent::Trade { asset_id, .. }
            | WsEvent::TickSize { asset_id, .. } => asset_id.clone(),
        };
        let Some((cond, is_yes)) = self.tokens.get(&asset).cloned() else { return };
        match ev {
            // The YES token's book and the YES legs of price changes carry the
            // whole unified book; NO-side book events are its mirror.
            WsEvent::Book { bids, asks, .. } if is_yes => {
                if let Some(s) = self.markets.get_mut(&cond) {
                    s.book.snapshot(&bids, &asks, now);
                    s.quotes.on_book(&s.book, now);
                }
                self.after_book(&cond, now);
            }
            WsEvent::PriceChange { side, price, size, .. } if is_yes => {
                if let Some(s) = self.markets.get_mut(&cond) {
                    s.book.apply(side, price, size, now);
                    s.quotes.on_book(&s.book, now);
                }
                self.after_book(&cond, now);
            }
            WsEvent::TickSize { tick, .. } if is_yes => {
                if let Some(s) = self.markets.get_mut(&cond) {
                    s.m.tick = tick;
                }
                self.requote(&cond, now);
            }
            WsEvent::Trade { price, size, taker, ts_ms, .. } => {
                let (price, taker) = to_yes(price, taker, is_yes);
                let t = YesTrade { price, size, taker, ts_ms, from_no: !is_yes };
                self.on_trade(&cond, &t, now);
            }
            _ => {}
        }
    }

    fn after_book(&mut self, cond: &str, now: i64) {
        let cfg = self.cfg.strategy.clone();
        let trig = self.markets.get_mut(cond).and_then(|s| {
            let mid = s.book.adj_mid(s.m.rewards.min_size)?;
            s.last_mid = s.book.mid().or(Some(mid));
            s.guard.on_mid(now, f(mid), &cfg)
        });
        if let Some(t) = trig {
            self.guard_event(cond, now, t);
        }
        self.requote(cond, now);
    }

    fn guard_event(&self, cond: &str, now: i64, t: GuardTrigger) {
        self.event(now, cond, t.reason.as_str(), t.detail);
    }

    fn on_trade(&mut self, cond: &str, t: &YesTrade, now: i64) {
        let cfg = self.cfg.strategy.clone();
        let (fills, trig, mid) = {
            let Some(s) = self.markets.get_mut(cond) else { return };
            s.prints += 1;
            s.last_print_ms = Some(now);
            let fills = s.quotes.on_trade(&s.book, t, now);
            (fills, s.guard.on_print(now, f(t.size), &cfg), s.book.mid())
        };
        self.row(Row::Print {
            ts: ts(if t.ts_ms > 0 { t.ts_ms } else { now }),
            recv: ts(now),
            cond: cond.to_string(),
            price: t.price,
            size: t.size,
            taker: if matches!(t.taker, super::types::TakerSide::Buy) { "BUY" } else { "SELL" },
            from_no: t.from_no,
        });
        for fill in fills {
            self.apply_fill(cond, &fill, mid);
        }
        if let Some(tr) = trig {
            self.guard_event(cond, now, tr);
        }
        self.requote(cond, now);
    }

    fn apply_fill(&mut self, cond: &str, fill: &PaperFill, mid: Option<Decimal>) {
        let (dinv, dcash) = match fill.side {
            BookSide::Bid => (fill.size, -fill.size * fill.price),
            BookSide::Ask => (-fill.size, fill.size * fill.price),
        };
        let (question, inv, position) = {
            let Some(s) = self.markets.get_mut(cond) else { return };
            s.cost = cost_after_fill(s.inv, s.cost, fill.side, fill.price, fill.size);
            s.inv += dinv;
            s.cash += dcash;
            s.fills += 1;
            (s.m.question.clone(), s.inv, s.position())
        };
        // PM-04: the carried state follows every fill (a restart reads it back).
        self.row(Row::Position { ts: ts(fill.ts_ms), cond: cond.to_string(), position });
        info!(market = %question, side = fill.side.as_str(), price = %fill.price, size = %fill.size, through = fill.through, %inv, "pm paper fill");
        self.row(Row::Fill {
            ts: ts(fill.ts_ms),
            cond: cond.to_string(),
            side: fill.side.as_str(),
            price: fill.price,
            size: fill.size,
            through: fill.through,
            mid,
        });
        self.send_ws(&PmWsOut::PmFill(PmFillDto {
            timestamp: ts(fill.ts_ms).to_rfc3339(),
            condition_id: cond.to_string(),
            question,
            side: fill.side.as_str().to_string(),
            price: f(fill.price),
            size: f(fill.size),
            through: fill.through,
            mid: mid.map(f),
        }));
    }

    // ---- quoting ----------------------------------------------------------

    /// Re-evaluates the guard and the targets of one market and moves its
    /// paper quotes. A quote is replaced only when its price changes, it is
    /// gone (filled) or its remaining size fell below the rewards min size.
    fn requote(&mut self, cond: &str, now: i64) {
        let cfg = self.cfg.strategy.clone();
        let Some(s) = self.markets.get_mut(cond) else { return };
        let mid = s.book.adj_mid(s.m.rewards.min_size).map(f);
        let pull = s.guard.pull_reason(now, &s.book, mid, s.m.end_date, &cfg);
        let changed = pull != s.pull;
        let prev = std::mem::replace(&mut s.pull, pull.clone());
        let (t, blocks) = if pull.is_some() {
            (Targets::default(), Blocks::default())
        } else {
            let st = InvState {
                inv: s.inv,
                cost: f(s.cost),
                trend_move_c: mid.map_or(0.0, |m| s.guard.trend_move_c(now, m, &cfg)),
            };
            targets_why(&s.m, &s.book, &st, &cfg)
        };
        let mut rows = Vec::new();
        for side in [BookSide::Bid, BookSide::Ask] {
            let (want, block): (Option<Target>, Option<SideBlock>) = match side {
                BookSide::Bid => (t.bid, blocks.bid),
                BookSide::Ask => (t.ask, blocks.ask),
            };
            let have = s.quotes.get(side).cloned();
            match (want, have) {
                (Some(w), have) => {
                    let keep = have.as_ref().is_some_and(|o| o.price == w.price && o.size >= s.m.rewards.min_size);
                    if !keep {
                        s.quotes.place(side, w.price, w.size, now, cfg.latency_ms);
                        rows.push((side, Some(w.price), Some(w.size), None));
                    }
                }
                (None, Some(_)) => {
                    s.quotes.cancel(side);
                    // A pulled market says why; otherwise the side's own rule (`trend`, else the cap / band).
                    let why = pull.as_ref().map_or_else(|| block.map_or("cap_or_band", SideBlock::as_str), PullReason::as_str);
                    rows.push((side, None, None, Some(why.to_string())));
                }
                (None, None) => {}
            }
        }
        for (side, price, size, reason) in rows {
            self.row(Row::Quote { ts: ts(now), cond: cond.to_string(), side: side.as_str(), price, size, reason });
        }
        // `no_book` (startup, reconnect) is shown as the market state only: an
        // event per market per reconnect would bury the guard triggers.
        let quiet = matches!(pull, Some(PullReason::NoBook)) || (pull.is_none() && prev == Some(PullReason::NoBook));
        if changed && !quiet {
            match (&pull, prev) {
                (Some(r), _) => self.event(now, cond, "pulled", r.as_str().to_string()),
                (None, Some(r)) => self.event(now, cond, "resumed", format!("after {}", r.as_str())),
                (None, None) => {}
            }
        }
    }

    // ---- selection --------------------------------------------------------

    /// Rebuilds the token map and tells the WS task which assets to follow.
    fn sync_tokens(&mut self) {
        self.tokens = self
            .markets
            .iter()
            .flat_map(|(id, s)| [(s.m.yes_token.clone(), (id.clone(), true)), (s.m.no_token.clone(), (id.clone(), false))])
            .collect();
        let mut assets: Vec<String> = self.tokens.keys().cloned().collect();
        assets.sort();
        if *self.assets_tx.borrow() != assets {
            let _ = self.assets_tx.send(assets);
        }
    }

    /// PM-04: puts back the markets that held a paper position when the
    /// previous run ended (position, cost basis and cash as stored), so a
    /// restart does not flatten them for free at the mark. Call once before
    /// the first selection; the markets stay until the position is closed
    /// (`apply_selection` keeps every market with inventory). A market the
    /// engine already holds is left as it is.
    pub fn restore(&mut self, held: Vec<Restored>) {
        let now = Utc::now().timestamp_millis();
        for r in held {
            let id = r.market.condition_id.clone();
            if self.markets.contains_key(&id) || r.position.inv.is_zero() {
                continue;
            }
            let mut s = self.new_state(r.market);
            s.last_mid = r.mid;
            self.markets.insert(id.clone(), s);
            self.carry(now, &id, r.position);
        }
        self.sync_tokens();
    }

    /// PM-05: positions whose market has no stored description. The selection keeps such a market as soon as the venue
    /// lists it and it starts with the position; started flat, its first fill would overwrite the stored row.
    pub fn await_listing(&mut self, unlisted: HashMap<String, Position>) {
        self.unlisted = unlisted;
    }

    fn carry(&mut self, now: i64, id: &str, p: Position) {
        let Some(s) = self.markets.get_mut(id) else { return };
        (s.inv, s.cost, s.cash) = (p.inv, p.cost, p.cash);
        self.event(now, id, "restored", format!("position {} shares, cost ${:.2}, cash ${:.2}", p.inv, p.cost, p.cash));
    }

    /// Applies a selector result: keeps markets with inventory, adds new ones,
    /// drops the rest (pulling their quotes), resubscribes the WS.
    pub fn apply_selection(&mut self, mut cands: Vec<Candidate>) {
        let now = Utc::now().timestamp_millis();
        // A scan under way when a market was settled still lists it.
        cands.retain(|c| !self.settled.contains(&c.market.condition_id));
        let held = self.markets.iter().filter(|(_, s)| !s.inv.is_zero()).map(|(k, _)| k);
        let keep: Vec<String> = held.chain(self.unlisted.keys()).cloned().collect();
        select(&mut cands, &keep, &self.cfg.selector);
        let chosen: Vec<&Candidate> = cands.iter().filter(|c| c.selected).collect();
        let drop: Vec<String> = self
            .markets
            .keys()
            .filter(|k| !keep.contains(k) && !chosen.iter().any(|c| &c.market.condition_id == *k))
            .cloned()
            .collect();
        for id in drop {
            let detail = self.markets.get(&id).map(|s| format!("rewards ${:.2}, trade P&L ${:.2}", s.rewards_usd, s.trade_pnl()));
            self.event(now, &id, "deselected", detail.unwrap_or_default());
            self.markets.remove(&id);
        }
        for c in &chosen {
            let id = c.market.condition_id.clone();
            self.row(Row::Market(Box::new(c.market.clone())));
            if let Some(s) = self.markets.get_mut(&id) {
                s.m = c.market.clone();
            } else {
                let state = self.new_state(c.market.clone());
                let est = c.estimate.map_or(String::new(), |e| format!("est share {:.1} %, ${:.1}/day", e.share * 100.0, e.reward_day));
                self.markets.insert(id.clone(), state);
                self.event(now, &id, "selected", format!("pool ${:.0}/day; {est}", c.market.rewards.rate_per_day));
                if let Some(p) = self.unlisted.remove(&id) {
                    self.carry(now, &id, p);
                }
            }
        }
        self.sync_tokens();
        self.candidates = cands
            .iter()
            .take(40)
            .map(|c| PmCandidateDto {
                condition_id: c.market.condition_id.clone(),
                question: c.market.question.clone(),
                pool_per_day: c.market.rewards.rate_per_day,
                price: c.market.price,
                end_date: c.market.end_date.map(|d| d.to_rfc3339()),
                est_share: c.estimate.map(|e| e.share),
                est_reward_day: c.estimate.map(|e| e.reward_day),
                selected: c.selected,
                reject: c.reject.map(str::to_string),
            })
            .collect();
        self.last_selection = Some(Utc::now());
        info!(markets = self.markets.len(), candidates = cands.len(), "pm selection applied");
    }

    // ---- settlement (PM-07) -----------------------------------------------

    /// Every market with an open position: a market can resolve early and may have no end date. A position waiting
    /// for its listing too (a resolved market is not listed any more).
    #[must_use]
    pub fn due_for_settlement(&self) -> Vec<String> {
        let held = self.markets.iter().filter(|(_, s)| !s.inv.is_zero()).map(|(k, _)| k);
        let mut due: Vec<String> = held.chain(self.unlisted.keys()).cloned().collect();
        due.sort();
        due
    }

    /// Books the results. An answer for a market without an open position does nothing.
    pub fn apply_resolutions(&mut self, answers: &[(String, Resolution)], now: i64) {
        for (id, answer) in answers {
            let stored = self.markets.get(id).filter(|s| !s.inv.is_zero());
            if stored.is_none() && !self.unlisted.contains_key(id) {
                continue;
            }
            match answer {
                Resolution::Resolved { yes_pays, disputed, tokens } => {
                    // Outcome 0 must be the token the position counts as YES, or the payout could be booked reversed.
                    if stored.is_some_and(|s| *tokens == [s.m.yes_token.as_str(), s.m.no_token.as_str()]) {
                        self.settle(id, *yes_pays, *disputed, now);
                    } else {
                        let why = if stored.is_none() { "no stored market" } else { "tokens differ or are missing" };
                        self.keep_unsettled(now, id, format!("token order not shown: {why}"));
                    }
                }
                Resolution::Pending(why) | Resolution::Unclear(why) => self.keep_unsettled(now, id, why.clone()),
            }
        }
    }

    /// The position stays. Logged once per market and reason; "not resolved yet" and a failed lookup are no risk
    /// event.
    fn keep_unsettled(&mut self, now: i64, id: &str, why: String) {
        if !self.unsettled.entry(id.to_string()).or_default().insert(why.clone()) {
            return;
        }
        if why == "no resolution row" || why.starts_with("lookup failed") {
            info!(condition_id = %id, reason = %why, "pm position not settled");
        } else {
            warn!(condition_id = %id, reason = %why, "pm position not settled");
            self.event(now, id, "unsettled", why);
        }
    }

    /// PM-07: the paper settlement. Quotes go first (nothing fills after it), then the payout is booked, the market is
    /// let go and one row (event, flat position, last P&L) goes to the store.
    fn settle(&mut self, id: &str, yes_pays: Decimal, disputed: bool, now: i64) {
        let mut pulled = Vec::new();
        if let Some(s) = self.markets.get_mut(id) {
            for side in [BookSide::Bid, BookSide::Ask] {
                if s.quotes.get(side).is_some() {
                    s.quotes.cancel(side);
                    pulled.push(side);
                }
            }
        }
        for side in pulled {
            self.row(Row::Quote { ts: ts(now), cond: id.to_string(), side: side.as_str(), price: None, size: None, reason: Some("settled".into()) });
        }
        let Some(s) = self.markets.get(id) else { return };
        let (inv, paid, rewards, fills) = (s.inv, s.inv * yes_pays, s.rewards_usd, s.fills);
        // cash + inv x payout: long YES receives it, short YES (= long NO) pays it out of the sale proceeds.
        let cash = s.cash + paid;
        let was = if disputed { " (was disputed)" } else { "" };
        let detail = format!(
            "YES pays {yes_pays}{was}; position {inv} shares, settlement ${paid:.2}, trade P&L ${cash:.2}, rewards ${rewards:.2}"
        );
        self.announce(now, id, "settled", &detail);
        self.row_kept(Row::Settled { ts: ts(now), cond: id.to_string(), detail, cash, yes_pays: f(yes_pays), rewards_usd: rewards });
        self.settled_rewards += rewards;
        self.settled_trade_pnl += f(cash);
        self.settled_fills += fills;
        self.settled.insert(id.to_string());
        self.unsettled.remove(id);
        self.markets.remove(id);
        self.sync_tokens();
    }

    // ---- clock ------------------------------------------------------------

    /// 1 s housekeeping: time-based guards, rewards samples, periodic rows,
    /// dashboard state.
    pub fn on_tick(&mut self, now: i64) {
        for r in std::mem::take(&mut self.unsent) {
            self.row_kept(r);
        }
        let ids: Vec<String> = self.markets.keys().cloned().collect();
        for id in &ids {
            // Orders whose latency has passed go live even on a quiet book.
            if let Some(s) = self.markets.get_mut(id) {
                s.quotes.on_book(&s.book, now);
            }
            self.requote(id, now);
            self.sample_rewards(id, now);
        }
        if now - self.last_book_ms >= self.cfg.book_every_s * 1000 {
            self.last_book_ms = now;
            for (id, s) in &self.markets {
                if s.book.has_snapshot {
                    let (bids, asks) = s.book.top(10);
                    self.row(Row::Book { ts: ts(now), cond: id.clone(), bids, asks });
                }
            }
        }
        if now - self.last_pnl_ms >= 60_000 {
            self.last_pnl_ms = now;
            // Re-sent every minute so a position dropped on a full store channel heals itself (the writer
            // retries a failed write); markets that never traded and hold nothing are skipped.
            for (id, s) in self.markets.iter().filter(|(_, s)| s.fills > 0 || !s.inv.is_zero()) {
                self.row(Row::Position { ts: ts(now), cond: id.clone(), position: s.position() });
            }
            for (id, s) in &self.markets {
                self.row(Row::Pnl {
                    ts: ts(now),
                    cond: id.clone(),
                    mid: s.mark().map(f),
                    inventory: f(s.inv),
                    cash: f(s.cash),
                    trade_pnl: s.trade_pnl(),
                    rewards_usd: s.rewards_usd,
                    worst_loss: s.worst_loss(),
                });
            }
        }
        let state = Arc::new(self.state(now));
        self.send_ws(&PmWsOut::PmState((*state).clone()));
        let _ = self.state_tx.send(state);
    }

    fn sample_rewards(&mut self, cond: &str, now: i64) {
        let Some(s) = self.markets.get_mut(cond) else { return };
        let n = s.sampler.due(now);
        if n == 0 {
            return;
        }
        let v_c = f(s.m.rewards.max_spread_c);
        let min = s.m.rewards.min_size;
        let (adj, ours, crowd) = match s.book.adj_mid(min).map(f) {
            Some(mid) => {
                let live = |o: Option<&PaperOrder>| o.filter(|o| o.live && o.size >= min).map(|o| (f(o.price), f(o.size)));
                let ours = qmin(
                    score_side(live(s.quotes.get(BookSide::Bid)), mid, v_c, true),
                    score_side(live(s.quotes.get(BookSide::Ask)), mid, v_c, false),
                    mid,
                );
                let lv = |side| s.book.levels(side).map(|(p, q)| (f(p), f(q))).collect::<Vec<_>>();
                let crowd = qmin(score_side(lv(BookSide::Bid), mid, v_c, true), score_side(lv(BookSide::Ask), mid, v_c, false), mid);
                (mid, ours, crowd)
            }
            None => (0.0, 0.0, 0.0),
        };
        let sh = share(ours, crowd);
        let usd = accrual(s.m.rewards.rate_per_day, sh) * f64::from(n);
        s.rewards_usd += usd;
        s.samples += u64::from(n);
        s.share_sum += sh * f64::from(n);
        s.last_share = sh;
        self.row(Row::Reward { ts: ts(now), cond: cond.to_string(), adj_mid: adj, our_q: ours, crowd_q: crowd, share: sh, usd });
    }

    // ---- dashboard --------------------------------------------------------

    fn market_dto(s: &MarketState) -> PmMarketDto {
        let (bids, asks) = s.book.top(10);
        let lv = |v: Vec<(Decimal, Decimal)>| v.into_iter().map(|(p, q)| PmLevelDto { price: f(p), size: f(q) }).collect();
        let q = |o: Option<&PaperOrder>| o.map(|o| PmQuoteDto { price: f(o.price), size: f(o.size), ahead: f(o.ahead), live: o.live });
        let state = match (&s.pull, s.quotes.bid.is_some(), s.quotes.ask.is_some()) {
            (Some(_), ..) | (None, false, false) => "pulled",
            (None, true, true) => "quoting",
            _ => "one_sided",
        };
        let inv = f(s.inv);
        PmMarketDto {
            condition_id: s.m.condition_id.clone(),
            question: s.m.question.clone(),
            slug: s.m.slug.clone(),
            outcome_yes: s.m.outcomes[0].clone(),
            outcome_no: s.m.outcomes[1].clone(),
            end_date: s.m.end_date.map(|d| d.to_rfc3339()),
            pool_per_day: s.m.rewards.rate_per_day,
            min_size: f(s.m.rewards.min_size),
            max_spread_c: f(s.m.rewards.max_spread_c),
            tick: f(s.m.tick),
            state: state.to_string(),
            pull_reason: s.pull.as_ref().map(|r| r.as_str().to_string()),
            mid: s.book.mid().map(f),
            adj_mid: s.book.adj_mid(s.m.rewards.min_size).map(f),
            best_bid: s.book.best_bid().map(f),
            best_ask: s.book.best_ask().map(f),
            bids: lv(bids),
            asks: lv(asks),
            our_bid: q(s.quotes.get(BookSide::Bid)),
            our_ask: q(s.quotes.get(BookSide::Ask)),
            inventory: inv,
            yes_shares: inv.max(0.0),
            no_shares: (-inv).max(0.0),
            cash: f(s.cash),
            trade_pnl: s.trade_pnl(),
            worst_loss: s.worst_loss(),
            rewards_usd: s.rewards_usd,
            last_share: s.last_share,
            mean_share: s.mean_share(),
            reward_rate_day: s.m.rewards.rate_per_day * s.mean_share(),
            samples: s.samples,
            fills: s.fills,
            prints: s.prints,
            last_print: s.last_print_ms.map(|t| ts(t).to_rfc3339()),
        }
    }

    #[must_use]
    pub fn state(&self, now: i64) -> PmStateDto {
        let mut markets: Vec<PmMarketDto> = self.markets.values().map(Self::market_dto).collect();
        markets.sort_by(|a, b| b.pool_per_day.total_cmp(&a.pool_per_day));
        let sum = |g: fn(&PmMarketDto) -> f64| markets.iter().map(g).sum::<f64>();
        // Settled markets are gone from the list; what they made stays in the run's totals.
        let rewards_usd = sum(|m| m.rewards_usd) + self.settled_rewards;
        let trade_pnl = sum(|m| m.trade_pnl) + self.settled_trade_pnl;
        let capital_usd = sum(|m| {
            m.our_bid.as_ref().map_or(0.0, |o| o.price * o.size) + m.our_ask.as_ref().map_or(0.0, |o| (1.0 - o.price) * o.size)
        });
        let totals = PmTotalsDto {
            rewards_usd,
            trade_pnl,
            net: rewards_usd + trade_pnl,
            worst_loss: sum(|m| m.worst_loss),
            reward_rate_day: sum(|m| m.reward_rate_day),
            capital_usd,
            fills: markets.iter().map(|m| m.fills).sum::<u64>() + self.settled_fills,
            markets_quoting: markets.iter().filter(|m| m.state != "pulled").count() as u64,
        };
        PmStateDto {
            run_id: self.run_id.clone(),
            started_at: self.started_at.to_rfc3339(),
            timestamp: ts(now).to_rfc3339(),
            ws_connected: self.ws_connected,
            last_selection: self.last_selection.map(|d| d.to_rfc3339()),
            markets,
            candidates: self.candidates.clone(),
            totals,
        }
    }
}

/// Fetches the rewards listing, filters, scores the best `prefilter` by pool
/// against their live books. The engine makes the final pick (it knows
/// which markets hold inventory).
///
/// # Errors
/// If the listing cannot be read.
pub async fn scan(rest: &RestClient, cfg: &EngineConfig) -> Result<Vec<Candidate>, String> {
    let now = Utc::now();
    let all = rest.rewarded_markets(cfg.max_pages).await?;
    let total = all.len();
    let mut ok: Vec<PmMarket> =
        all.into_iter().filter(|m| reject_reason(m, now, &cfg.selector, &cfg.strategy).is_none()).collect();
    ok.sort_by(|a, b| b.rewards.rate_per_day.total_cmp(&a.rewards.rate_per_day));
    ok.truncate(cfg.selector.prefilter);
    let mut out = Vec::with_capacity(ok.len());
    for mut m in ok {
        let (est, reject) = match rest.book(&m.yes_token).await {
            Ok(b) => {
                if let Some(t) = b.tick {
                    m.tick = t;
                }
                if let Some(s) = b.min_order_size {
                    m.min_order_size = s;
                }
                let mut book = YesBook::default();
                book.snapshot(&b.bids, &b.asks, now.timestamp_millis());
                (estimate(&m, &book, &cfg.strategy), None)
            }
            Err(e) => {
                warn!(market = %m.slug, error = %e, "book fetch failed");
                (None, Some("book unavailable"))
            }
        };
        out.push(Candidate { market: m, estimate: est, reject, selected: false });
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    info!(listed = total, scored = out.len(), "pm scan done");
    Ok(out)
}

/// PM-07: how often open positions are checked for a resolution, and the longest wait after refusals.
pub const SETTLE_POLL: Duration = Duration::from_hours(1);
const SETTLE_POLL_MAX: Duration = Duration::from_hours(8);

/// The wait before the next check: doubled while the venue refuses, else back to [`SETTLE_POLL`].
#[must_use]
pub fn next_settle_wait(last: Duration, back_off: bool) -> Duration {
    if back_off {
        (last * 2).min(SETTLE_POLL_MAX)
    } else {
        SETTLE_POLL
    }
}

/// What one check brought back.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Lookup {
    pub answers: Vec<(String, Resolution)>,
    /// A request was refused (429 or 5xx): wait longer.
    pub back_off: bool,
}

/// `GET path: HTTP 429 ...` -> the reason without the long path, and whether it is a refusal to back off from.
fn refusal(e: &str) -> (String, bool) {
    let why = format!("lookup failed: {}", e.rsplit(": ").next().unwrap_or(e));
    (why, e.contains(": HTTP 429") || e.contains(": HTTP 5"))
}

/// Asks the venue for the result of the given conditions, [`MAX_RESOLUTION_IDS`] a request. For the resolved ones it
/// also reads their token order. After a refusal nothing more is asked in this round.
pub async fn check_resolutions(rest: &RestClient, due: Vec<String>) -> Lookup {
    let mut out = Lookup::default();
    for chunk in due.chunks(MAX_RESOLUTION_IDS) {
        if out.back_off {
            break;
        }
        match rest.resolutions(chunk).await {
            Ok(v) => out.answers.extend(chunk.iter().map(|id| (id.clone(), parse_resolution(&v, id)))),
            Err(e) => {
                let (why, back_off) = refusal(&e);
                out.back_off |= back_off;
                out.answers.extend(chunk.iter().map(|id| (id.clone(), Resolution::Pending(why.clone()))));
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let resolved: Vec<String> =
        out.answers.iter().filter(|(_, r)| matches!(r, Resolution::Resolved { .. })).map(|(id, _)| id.clone()).collect();
    for chunk in resolved.chunks(MAX_RESOLUTION_IDS) {
        if out.back_off {
            break;
        }
        match rest.closed_markets(chunk).await {
            Ok(v) => {
                for (id, answer) in &mut out.answers {
                    if let (true, Resolution::Resolved { tokens, .. }) = (chunk.contains(id), answer) {
                        *tokens = parse_market_tokens(&v, id).unwrap_or_default();
                    }
                }
            }
            Err(e) => {
                let (why, back_off) = refusal(&e);
                out.back_off |= back_off;
                for (id, answer) in &mut out.answers {
                    if chunk.contains(id) {
                        *answer = Resolution::Pending(why.clone());
                    }
                }
            }
        }
    }
    out
}

/// Runs [`scan`] now and every `reselect_hours`; failures retry in 5 min.
pub async fn selection_loop(rest: RestClient, cfg: EngineConfig, tx: mpsc::Sender<Vec<Candidate>>) {
    loop {
        let wait = match scan(&rest, &cfg).await {
            Ok(c) => {
                if tx.send(c).await.is_err() {
                    return;
                }
                Duration::from_secs(cfg.selector.reselect_hours.max(1).unsigned_abs() * 3600)
            }
            Err(e) => {
                warn!(error = %e, "pm scan failed; retrying in 5 min");
                Duration::from_mins(5)
            }
        };
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;
    use crate::polymarket::strategy::CapMode;
    use crate::polymarket::types::{RewardParams, TakerSide};

    fn market() -> PmMarket {
        PmMarket {
            condition_id: "C".into(),
            question: "Will it?".into(),
            slug: "will-it".into(),
            yes_token: "Y".into(),
            no_token: "N".into(),
            outcomes: ["Yes".into(), "No".into()],
            tick: dec!(0.01),
            min_order_size: dec!(5),
            rewards: RewardParams { rate_per_day: 1440.0, min_size: dec!(100), max_spread_c: dec!(3) },
            end_date: None,
            price: 0.5,
            volume_24h: 0.0,
            competitiveness: 0.0,
            one_day_change: 0.0,
        }
    }

    fn empty_state() -> PmStateDto {
        PmStateDto {
            run_id: String::new(),
            started_at: String::new(),
            timestamp: String::new(),
            ws_connected: false,
            last_selection: None,
            markets: Vec::new(),
            candidates: Vec::new(),
            totals: PmTotalsDto {
                rewards_usd: 0.0,
                trade_pnl: 0.0,
                net: 0.0,
                worst_loss: 0.0,
                reward_rate_day: 0.0,
                capital_usd: 0.0,
                fills: 0,
                markets_quoting: 0,
            },
        }
    }

    fn engine() -> (Engine, mpsc::Receiver<Row>, watch::Receiver<Vec<String>>) {
        engine_with(StrategyConfig { latency_ms: 0, ..StrategyConfig::default() })
    }

    fn engine_with(strategy: StrategyConfig) -> (Engine, mpsc::Receiver<Row>, watch::Receiver<Vec<String>>) {
        let (store_tx, store_rx) = mpsc::channel(10_000);
        let (assets_tx, assets_rx) = watch::channel(Vec::new());
        let cfg = EngineConfig { strategy, ..EngineConfig::default() };
        let state_tx = watch::channel(Arc::new(empty_state())).0;
        let mut e = Engine::new(cfg, "t".into(), Some(store_tx), state_tx, broadcast::channel(64).0, assets_tx);
        e.apply_selection(vec![Candidate { market: market(), estimate: None, reject: None, selected: false }]);
        (e, store_rx, assets_rx)
    }

    fn ev(e: WsEvent, rx_ms: i64) -> WsIn {
        WsIn::Event { ev: e, rx_ms }
    }

    fn snapshot(e: &mut Engine, now: i64) {
        e.on_ws(ev(
            WsEvent::Book { asset_id: "Y".into(), bids: vec![(dec!(0.49), dec!(300))], asks: vec![(dec!(0.51), dec!(300))] },
            now,
        ));
    }

    #[test]
    fn a_market_without_a_two_sided_book_is_not_made() {
        let (e, _, assets) = engine();
        // No estimate -> not selected, nothing held -> no market.
        assert!(e.markets.is_empty());
        assert!(assets.borrow().is_empty());
    }

    fn engine_with_market() -> (Engine, mpsc::Receiver<Row>, watch::Receiver<Vec<String>>) {
        engine_with_market_cfg(StrategyConfig { latency_ms: 0, ..StrategyConfig::default() })
    }

    /// The selector picks the test market (it has an estimate).
    fn select_market(e: &mut Engine) {
        let m = market();
        let mut book = YesBook::default();
        book.snapshot(&[(dec!(0.49), dec!(300))], &[(dec!(0.51), dec!(300))], 0);
        let est = estimate(&m, &book, &e.cfg.strategy);
        e.apply_selection(vec![Candidate { market: m, estimate: est, reject: None, selected: false }]);
    }

    fn engine_with_market_cfg(strategy: StrategyConfig) -> (Engine, mpsc::Receiver<Row>, watch::Receiver<Vec<String>>) {
        let (mut e, rx, assets) = engine_with(strategy);
        select_market(&mut e);
        (e, rx, assets)
    }

    /// Every row the engine has sent so far.
    fn drain(rx: &mut mpsc::Receiver<Row>) -> Vec<Row> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    /// `(side, reason)` of every quote the engine cancelled.
    fn cancels(rows: &[Row]) -> Vec<(&'static str, String)> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Quote { side, price: None, reason: Some(why), .. } => Some((*side, why.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn quotes_follow_the_book_and_no_prints_fill_the_yes_ask() {
        let (mut e, _rx, assets) = engine_with_market();
        assert_eq!(*assets.borrow(), vec!["N".to_string(), "Y".to_string()]);
        let t0 = Utc::now().timestamp_millis();
        snapshot(&mut e, t0);
        let s = &e.markets["C"];
        assert_eq!(s.quotes.bid.as_ref().map(|o| o.price), Some(dec!(0.49)));
        assert_eq!(s.quotes.ask.as_ref().map(|o| o.price), Some(dec!(0.51)));
        // Go live (latency 0) behind the 300 displayed.
        e.on_tick(t0 + 1);
        // A NO taker SELL at 0.48 is a YES taker BUY at 0.52: it lifts through our 0.51 ask.
        e.on_ws(ev(WsEvent::Trade { asset_id: "N".into(), price: dec!(0.48), size: dec!(40), taker: TakerSide::Sell, ts_ms: t0 + 2 }, t0 + 2));
        let s = &e.markets["C"];
        assert_eq!(s.inv, dec!(-40));
        assert_eq!(s.cash, dec!(20.40));
        // Selling 40 YES from flat = buying 40 NO at 0.49.
        assert_eq!(s.cost, dec!(19.60));
        assert_eq!(s.fills, 1);
    }

    #[test]
    fn the_trend_guard_pulls_the_adding_side_through_the_engine() {
        // The jump guard is out of the way: the 10 c step below, after two quiet hours, would trip it too.
        let strat = StrategyConfig { latency_ms: 0, trend_c: 5.0, trend_h: 6.0, jump_c: 100.0, ..StrategyConfig::default() };
        let (mut e, mut rx, _) = engine_with_market_cfg(strat);
        let t0 = Utc::now().timestamp_millis();
        snapshot(&mut e, t0);
        let s = &e.markets["C"];
        assert!(s.quotes.bid.is_some() && s.quotes.ask.is_some());
        assert!(cancels(&drain(&mut rx)).is_empty());
        // Two hours later the mid is 0.60: a 10 c rise. Flat, selling YES adds against it.
        e.on_ws(ev(
            WsEvent::Book { asset_id: "Y".into(), bids: vec![(dec!(0.59), dec!(300))], asks: vec![(dec!(0.61), dec!(300))] },
            t0 + 2 * 3_600_000,
        ));
        let s = &e.markets["C"];
        assert_eq!(s.pull, None);
        assert_eq!(s.quotes.bid.as_ref().map(|o| o.price), Some(dec!(0.59)));
        assert!(s.quotes.ask.is_none());
        // PM-04: the pulled ask is recorded as `trend`, not as the cap / band.
        assert_eq!(cancels(&drain(&mut rx)), vec![("ask", "trend".to_string())]);
    }

    /// Which sides are quoted on a 0.49 / 0.51 book when the engine was given `seeds` before the market came.
    fn sides_after_seeding(trend_c: f64, seeds: &[(i64, f64)], restored: bool) -> (bool, bool) {
        let strat = StrategyConfig { latency_ms: 0, trend_c, trend_h: 6.0, ..StrategyConfig::default() };
        let (mut e, _rx, _) = engine_with(strat);
        let t0 = Utc::now().timestamp_millis();
        e.seed_trend(HashMap::from([("C".to_string(), seeds.iter().map(|(ago, mid)| (t0 - ago, *mid)).collect())]));
        if restored {
            let flat_enough = Position { inv: dec!(-1), cost: dec!(0.5), cash: dec!(0.5) };
            e.restore(vec![Restored { market: market(), position: flat_enough, mid: None }]);
        } else {
            select_market(&mut e);
        }
        snapshot(&mut e, t0);
        let q = &e.markets["C"].quotes;
        (q.bid.is_some(), q.ask.is_some())
    }

    #[test]
    fn seeded_history_keeps_the_trend_guard_up_across_a_restart() {
        const H: i64 = 3_600_000;
        // The mid rose 10 c over the last two hours: selling YES would add against it.
        let rise = [(2 * H, 0.40), (H, 0.45)];
        assert_eq!(sides_after_seeding(5.0, &rise, false), (true, false));
        assert_eq!(sides_after_seeding(5.0, &rise, true), (true, false), "a restored market is seeded too");
        // No history, history older than the window, or the guard off: as without seeds.
        assert_eq!(sides_after_seeding(5.0, &[], false), (true, true));
        assert_eq!(sides_after_seeding(5.0, &[(7 * H, 0.40)], false), (true, true));
        assert_eq!(sides_after_seeding(0.0, &rise, false), (true, true));
    }

    #[test]
    fn an_inventory_cap_still_records_cap_or_band() {
        let strat = StrategyConfig { latency_ms: 0, cap_mode: CapMode::Shares, cap_k: 1.0, ..StrategyConfig::default() };
        let (mut e, mut rx, _) = engine_with_market_cfg(strat);
        let t0 = Utc::now().timestamp_millis();
        snapshot(&mut e, t0);
        e.on_tick(t0 + 1);
        drain(&mut rx);
        // Short 40 YES: another 100 would pass 1 quote size -> the ask goes; no trend guard is on.
        e.on_ws(ev(WsEvent::Trade { asset_id: "N".into(), price: dec!(0.48), size: dec!(40), taker: TakerSide::Sell, ts_ms: t0 + 2 }, t0 + 2));
        assert_eq!(cancels(&drain(&mut rx)), vec![("ask", "cap_or_band".to_string())]);
    }

    /// Fills the test market's quotes twice: a NO taker lifts our whole ask (short 100), then a YES taker
    /// sells 30 through our bid (short 70). Returns the time of the last event.
    fn trade_twice(e: &mut Engine, t0: i64) -> i64 {
        snapshot(e, t0);
        e.on_tick(t0 + 1);
        e.on_ws(ev(WsEvent::Trade { asset_id: "N".into(), price: dec!(0.48), size: dec!(100), taker: TakerSide::Sell, ts_ms: t0 + 2 }, t0 + 2));
        e.on_ws(ev(WsEvent::Trade { asset_id: "Y".into(), price: dec!(0.48), size: dec!(30), taker: TakerSide::Sell, ts_ms: t0 + 3 }, t0 + 3));
        t0 + 3
    }

    #[test]
    fn every_fill_sends_the_carried_position() {
        let (mut e, mut rx, _) = engine_with_market_cfg(StrategyConfig { latency_ms: 0, ..StrategyConfig::default() });
        let t0 = Utc::now().timestamp_millis();
        trade_twice(&mut e, t0);
        let sent: Vec<Position> = drain(&mut rx)
            .into_iter()
            .filter_map(|r| match r {
                Row::Position { cond, position, .. } if cond == "C" => Some(position),
                _ => None,
            })
            .collect();
        // short 100 for $49 of NO (cash +51), then 30 bought back at 0.49 (the cost basis is released pro rata).
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], Position { inv: dec!(-100), cost: dec!(49), cash: dec!(51) });
        assert_eq!(sent[1], Position { inv: dec!(-70), cost: dec!(34.3), cash: dec!(36.3) });
        assert_eq!(e.markets["C"].position(), sent[1]);
        // The minute tick re-sends it (heals a row dropped on a full store channel).
        e.on_tick(t0 + 60_004);
        let again = drain(&mut rx).into_iter().filter(|r| matches!(r, Row::Position { .. })).count();
        assert_eq!(again, 1);
    }

    #[test]
    fn a_restart_restores_position_cost_and_the_next_quotes() {
        // Cost cap $60: from flat a 100-share quote costs ~$50 (ok); short 70 with a $34.30 basis it costs ~$84 -> no ask,
        // while the bid reduces the position and always quotes.
        let strat = StrategyConfig { latency_ms: 0, cap_mode: CapMode::Cost, max_worst_loss_usd: 60.0, ..StrategyConfig::default() };
        let (mut a, mut rx, _) = engine_with_market_cfg(strat.clone());
        let t0 = Utc::now().timestamp_millis();
        let t_last = trade_twice(&mut a, t0);
        let rows = drain(&mut rx);
        // What the store holds after the run: the last Position row per market, plus pm_markets.
        let stored = rows
            .into_iter()
            .filter_map(|r| match r {
                Row::Position { cond, position, .. } if cond == "C" => Some(position),
                _ => None,
            })
            .next_back()
            .expect("a position was stored");
        assert_eq!(stored, a.markets["C"].position());

        // Restart: a new engine, no markets, reads the position back before the first selection.
        let (mut b, mut brx, bassets) = engine_with(strat.clone());
        assert!(b.markets.is_empty());
        b.restore(vec![Restored { market: market(), position: stored, mid: None }]);
        assert_eq!(*bassets.borrow(), vec!["N".to_string(), "Y".to_string()], "the WS follows the restored market");
        assert_eq!(b.markets["C"].position(), a.markets["C"].position());
        // No book yet, no mark: the position counts at its cost, so trade P&L is what was realised (30 shares x 2 c),
        // not the $36.30 of sale proceeds with the 70 shares owed for them left out.
        assert!((b.markets["C"].trade_pnl() - 0.6).abs() < 1e-9, "{}", b.markets["C"].trade_pnl());
        let ev_kinds: Vec<String> = drain(&mut brx)
            .into_iter()
            .filter_map(|r| match r {
                Row::Event { kind, .. } => Some(kind),
                _ => None,
            })
            .collect();
        assert_eq!(ev_kinds, vec!["restored".to_string()]);
        // The first selection keeps it (it holds inventory) and refreshes its listing data.
        select_market(&mut b);
        assert_eq!(b.markets["C"].position(), stored);

        // The same book arrives at both: identical next quotes (bid reduces and quotes, ask is over the cost cap).
        let t1 = t_last + 600_000;
        snapshot(&mut a, t1);
        snapshot(&mut b, t1);
        let quote = |e: &Engine, side| e.markets["C"].quotes.get(side).map(|o| (o.price, o.size));
        assert_eq!(quote(&a, BookSide::Bid), Some((dec!(0.49), dec!(100))));
        assert_eq!(quote(&a, BookSide::Ask), None);
        assert_eq!(quote(&b, BookSide::Bid), quote(&a, BookSide::Bid));
        assert_eq!(quote(&b, BookSide::Ask), quote(&a, BookSide::Ask));
        assert_eq!(b.markets["C"].position(), a.markets["C"].position());

        // Without the cost basis the restart would quote the ask again: the test would notice.
        let (mut c, _crx, _) = engine_with(strat);
        c.restore(vec![Restored { market: market(), position: Position { cost: Decimal::ZERO, ..stored }, mid: None }]);
        select_market(&mut c);
        snapshot(&mut c, t1);
        assert!(c.markets["C"].quotes.ask.is_some());
    }

    /// PM-05: the stored position had no market row. It waits, keeps its market in the selection without an estimate, and
    /// is what the next fill adds to.
    #[test]
    fn a_position_without_a_stored_market_comes_back_when_the_market_is_listed() {
        let (mut e, mut rx, assets) = engine();
        let stored = Position { inv: dec!(-70), cost: dec!(34.30), cash: dec!(36.30) };
        e.await_listing(HashMap::from([("C".to_string(), stored)]));
        e.apply_selection(Vec::new());
        assert!(e.markets.is_empty(), "the venue does not list it yet");
        e.apply_selection(vec![Candidate { market: market(), estimate: None, reject: Some("ends soon"), selected: false }]);
        assert_eq!(e.markets["C"].position(), stored);
        assert_eq!(*assets.borrow(), vec!["N".to_string(), "Y".to_string()]);
        let kinds: Vec<String> = drain(&mut rx).into_iter().filter_map(|r| if let Row::Event { kind, .. } = r { Some(kind) } else { None }).collect();
        assert_eq!(kinds, ["selected", "restored"]);
        // Applied once: closed later, the market is let go and comes back flat.
        e.markets.get_mut("C").expect("market").inv = Decimal::ZERO;
        e.apply_selection(Vec::new());
        assert!(e.markets.is_empty());
        select_market(&mut e);
        assert_eq!(e.markets["C"].position(), Position::default());
    }

    #[test]
    fn a_restored_position_is_marked_at_the_last_recorded_mid_until_the_book_arrives() {
        let (mut e, mut rx, _) = engine_with(StrategyConfig { latency_ms: 0, ..StrategyConfig::default() });
        let short = Position { inv: dec!(-70), cost: dec!(34.3), cash: dec!(36.3) };
        e.restore(vec![Restored { market: market(), position: short, mid: Some(dec!(0.40)) }]);
        drain(&mut rx);
        e.on_tick(Utc::now().timestamp_millis() + 60_000);
        let pnl: Vec<(Option<f64>, f64)> = drain(&mut rx)
            .into_iter()
            .filter_map(|r| match r {
                Row::Pnl { mid, trade_pnl, .. } => Some((mid, trade_pnl)),
                _ => None,
            })
            .collect();
        // 36.3 received - 70 shares owed x 0.40.
        assert_eq!(pnl.len(), 1);
        assert_eq!(pnl[0].0, Some(0.40));
        assert!((pnl[0].1 - 8.3).abs() < 1e-9, "{}", pnl[0].1);
        // A long position with no mid at all counts at its cost.
        let (mut l, _lrx, _) = engine_with(StrategyConfig::default());
        let long = Position { inv: dec!(10), cost: dec!(4), cash: dec!(-4) };
        l.restore(vec![Restored { market: market(), position: long, mid: None }]);
        assert!(l.markets["C"].trade_pnl().abs() < 1e-9, "{}", l.markets["C"].trade_pnl());
    }

    /// PM-06: rewards are carried with the position, so `net` keeps one scope.
    #[test]
    fn rewards_come_back_with_a_carried_position() {
        let held = Position { inv: dec!(10), cost: dec!(4), cash: dec!(-4) };
        let (mut e, _rx, _) = engine();
        e.seed_rewards(HashMap::from([("C".to_string(), 12.5)]));
        e.restore(vec![Restored { market: market(), position: held, mid: Some(dec!(0.40)) }]);
        // Trade P&L is 0 here (10 x 0.40 - 4), so net is the rewards alone.
        let totals = e.state(0).totals;
        assert!((totals.rewards_usd - 12.5).abs() < 1e-9 && (totals.net - 12.5).abs() < 1e-9, "{totals:?}");
        // Closed, let go and picked up again: a fresh market starts from nothing.
        e.markets.get_mut("C").expect("market").inv = Decimal::ZERO;
        e.apply_selection(Vec::new());
        select_market(&mut e);
        assert!(e.state(0).totals.rewards_usd.abs() < 1e-9);

        // The same for a position that waits for its market to be listed.
        let (mut u, _urx, _) = engine();
        u.seed_rewards(HashMap::from([("C".to_string(), 7.0)]));
        u.await_listing(HashMap::from([("C".to_string(), held)]));
        select_market(&mut u);
        assert!((u.state(0).totals.rewards_usd - 7.0).abs() < 1e-9);
    }

    #[test]
    fn restoring_skips_flat_positions_and_markets_already_held() {
        let (mut e, _rx, _) = engine_with(StrategyConfig::default());
        let flat = Position::default();
        e.restore(vec![Restored { market: market(), position: flat, mid: None }]);
        assert!(e.markets.is_empty(), "a flat position is not a market to hold");
        let held = Position { inv: dec!(10), cost: dec!(4), cash: dec!(-4) };
        e.restore(vec![Restored { market: market(), position: held, mid: None }]);
        // A second restore of the same market leaves the live state alone.
        let newer = Position { inv: dec!(99), cost: dec!(1), cash: dec!(1) };
        e.restore(vec![Restored { market: market(), position: newer, mid: None }]);
        assert_eq!(e.markets["C"].position(), held);
    }

    #[test]
    fn rewards_accrue_per_minute_sample() {
        let (mut e, _rx, _) = engine_with_market();
        let t0 = Utc::now().timestamp_millis();
        snapshot(&mut e, t0);
        e.on_tick(t0 + 1);
        // Run three minutes of ticks; the book must stay fresh.
        let mut t = t0 + 1;
        while t < t0 + 180_000 {
            t += 1000;
            if (t - t0) % 30_000 == 1 {
                snapshot(&mut e, t);
            }
            e.on_tick(t);
        }
        let s = &e.markets["C"];
        assert!(s.samples >= 2, "samples {}", s.samples);
        // ours 100 x (2/3)^2 per side vs crowd 300 x (2/3)^2 -> share 1/4; $1440/day -> $0.25 per sample.
        assert!((s.last_share - 0.25).abs() < 1e-9, "{}", s.last_share);
        assert!((s.rewards_usd - 0.25 * s.samples as f64).abs() < 1e-9);
    }

    #[test]
    fn a_jump_pulls_both_quotes_and_records_an_event() {
        let (mut e, mut rx, _) = engine_with_market();
        let t0 = Utc::now().timestamp_millis();
        snapshot(&mut e, t0);
        e.on_ws(ev(
            WsEvent::Book { asset_id: "Y".into(), bids: vec![(dec!(0.55), dec!(300))], asks: vec![(dec!(0.57), dec!(300))] },
            t0 + 1000,
        ));
        let s = &e.markets["C"];
        assert_eq!(s.pull, Some(PullReason::Jump));
        assert!(s.quotes.bid.is_none() && s.quotes.ask.is_none());
        let mut kinds = Vec::new();
        while let Ok(r) = rx.try_recv() {
            if let Row::Event { kind, .. } = r {
                kinds.push(kind);
            }
        }
        assert!(kinds.contains(&"jump".to_string()) && kinds.contains(&"pulled".to_string()), "{kinds:?}");
        let st = e.state(t0 + 1000);
        assert_eq!(st.markets[0].state, "pulled");
        assert_eq!(st.markets[0].pull_reason.as_deref(), Some("jump"));
    }

    // ---- PM-07 settlement ---------------------------------------------------

    fn holding(position: Position) -> (Engine, mpsc::Receiver<Row>, watch::Receiver<Vec<String>>) {
        let (mut e, mut rx, assets) = engine();
        e.restore(vec![Restored { market: market(), position, mid: Some(dec!(0.40)) }]);
        drain(&mut rx);
        (e, rx, assets)
    }

    fn resolution(yes_pays: Decimal) -> Resolution {
        Resolution::Resolved { yes_pays, disputed: false, tokens: vec!["Y".into(), "N".into()] }
    }

    fn answer(yes_pays: Decimal) -> Vec<(String, Resolution)> {
        vec![("C".to_string(), resolution(yes_pays))]
    }

    fn pos(inv: Decimal, cost: Decimal, cash: Decimal) -> Position {
        Position { inv, cost, cash }
    }

    fn event_kinds(rows: &[Row]) -> Vec<String> {
        rows.iter().filter_map(|r| if let Row::Event { kind, .. } = r { Some(kind.clone()) } else { None }).collect()
    }

    /// `(cash, YES pays, rewards)` of every settlement row.
    fn settlements(rows: &[Row]) -> Vec<(Decimal, f64, f64)> {
        rows.iter()
            .filter_map(|r| if let Row::Settled { cash, yes_pays, rewards_usd, .. } = r { Some((*cash, *yes_pays, *rewards_usd)) } else { None })
            .collect()
    }

    #[test]
    fn a_resolved_market_is_settled_to_cash_computed_by_hand() {
        // Long: 100 YES bought at 0.40 (cash -40). Short: 70 YES owed (= NO), cash +36.3.
        let long = pos(dec!(100), dec!(40), dec!(-40));
        let short = pos(dec!(-70), dec!(34.3), dec!(36.3));
        for (held, yes_pays, cash) in [
            (long, dec!(1), dec!(60)),
            (long, dec!(0), dec!(-40)),
            (long, dec!(0.5), dec!(10)),
            (short, dec!(1), dec!(-33.7)),
            (short, dec!(0), dec!(36.3)),
            (short, dec!(0.5), dec!(1.3)),
        ] {
            let what = format!("inv {} yes {yes_pays}", held.inv);
            let (mut e, mut rx, assets) = holding(held);
            e.markets.get_mut("C").expect("C").rewards_usd = 12.5;
            let now = Utc::now().timestamp_millis();
            assert_eq!(e.due_for_settlement(), ["C"], "{what}");
            e.apply_resolutions(&answer(yes_pays), now);
            let rows = drain(&mut rx);
            assert_eq!(settlements(&rows), [(cash, f(yes_pays), 12.5)], "{what}");
            // Let go: no market, no subscription, nothing left to ask about.
            assert!(e.markets.is_empty() && assets.borrow().is_empty(), "{what}");
            assert!(e.due_for_settlement().is_empty(), "{what}");
            // The run's totals keep what the market made and earned.
            let t = e.state(now).totals;
            assert!((t.rewards_usd - 12.5).abs() < 1e-9 && (t.trade_pnl - f(cash)).abs() < 1e-9, "{what}: {t:?}");
            assert!((t.net - 12.5 - f(cash)).abs() < 1e-9, "{what}: {t:?}");
        }
    }

    #[test]
    fn settlement_pulls_the_quotes_first_and_nothing_fills_afterwards() {
        let (mut e, mut rx, _) = engine_with_market();
        let t0 = Utc::now().timestamp_millis();
        let last = trade_twice(&mut e, t0);
        assert!(e.markets["C"].quotes.bid.is_some() || e.markets["C"].quotes.ask.is_some());
        drain(&mut rx);
        e.apply_resolutions(&answer(dec!(0)), last + 1);
        let rows = drain(&mut rx);
        let pulled = rows.iter().take_while(|r| matches!(r, Row::Quote { price: None, reason: Some(why), .. } if why == "settled")).count();
        assert!(pulled > 0 && matches!(rows[pulled], Row::Settled { .. }) && rows.len() == pulled + 1, "{rows:?}");
        for (asset, price) in [("Y", dec!(0.10)), ("Y", dec!(0.90)), ("N", dec!(0.10)), ("N", dec!(0.90))] {
            for taker in [TakerSide::Buy, TakerSide::Sell] {
                e.on_ws(ev(WsEvent::Trade { asset_id: asset.into(), price, size: dec!(1000), taker, ts_ms: last + 2 }, last + 2));
            }
        }
        snapshot(&mut e, last + 3);
        e.on_tick(last + 60_000);
        assert!(!drain(&mut rx).iter().any(|r| matches!(r, Row::Fill { .. } | Row::Position { .. } | Row::Quote { .. })));
    }

    #[test]
    fn a_second_answer_changes_nothing_and_the_market_does_not_come_back() {
        let (mut e, mut rx, _) = holding(pos(dec!(100), dec!(40), dec!(-40)));
        let now = Utc::now().timestamp_millis();
        e.apply_resolutions(&answer(dec!(1)), now);
        let totals = e.state(now).totals;
        drain(&mut rx);
        e.apply_resolutions(&answer(dec!(1)), now);
        e.apply_resolutions(&answer(dec!(0)), now);
        assert!(drain(&mut rx).is_empty());
        assert_eq!(e.state(now).totals.trade_pnl.to_bits(), totals.trade_pnl.to_bits());
        // A scan that was already under way still lists it.
        select_market(&mut e);
        assert!(e.markets.is_empty());
    }

    #[test]
    fn an_answer_that_is_not_a_result_keeps_the_position_and_is_logged_once() {
        let held = pos(dec!(-70), dec!(34.3), dec!(36.3));
        let (mut e, mut rx, _) = holding(held);
        let now = Utc::now().timestamp_millis();
        let one = |r: Resolution| vec![("C".to_string(), r)];
        // Not resolved yet, or a refused request: no risk event.
        e.apply_resolutions(&one(Resolution::Pending("no resolution row".into())), now);
        e.apply_resolutions(&one(Resolution::Pending("lookup failed: HTTP 429".into())), now);
        assert!(drain(&mut rx).is_empty());
        let disputed = one(Resolution::Pending("status disputed".into()));
        let unclear = one(Resolution::Unclear("price 69".into()));
        for a in [&disputed, &disputed, &unclear, &disputed, &unclear] {
            e.apply_resolutions(a, now);
        }
        // The token order is not the stored one, or could not be read: never booked the other way round.
        for tokens in [vec!["N".to_string(), "Y".to_string()], Vec::new()] {
            e.apply_resolutions(&one(Resolution::Resolved { yes_pays: dec!(1), disputed: false, tokens }), now);
        }
        let rows = drain(&mut rx);
        assert_eq!(event_kinds(&rows), ["unsettled", "unsettled", "unsettled"], "once per reason");
        assert!(settlements(&rows).is_empty());
        assert_eq!(e.markets["C"].position(), held);
        // The result comes later: it still settles.
        e.apply_resolutions(&answer(dec!(0)), now);
        assert_eq!(settlements(&drain(&mut rx)), [(dec!(36.3), 0.0, 0.0)]);
    }

    #[test]
    fn every_open_position_is_asked_about_whatever_its_end_date() {
        let held = pos(dec!(10), dec!(4), dec!(-4));
        let now = Utc::now().timestamp_millis();
        for end_date in [None, Some(ts(now - 1000)), Some(ts(now + 3_600_000))] {
            let (mut e, _rx, _) = engine();
            e.restore(vec![Restored { market: PmMarket { end_date, ..market() }, position: held, mid: None }]);
            assert_eq!(e.due_for_settlement(), ["C"], "{end_date:?}");
            // Flat: nothing to settle.
            e.markets.get_mut("C").expect("C").inv = Decimal::ZERO;
            assert!(e.due_for_settlement().is_empty());
        }
    }

    /// Without the stored market the token order cannot be shown: keep, and settle once the listing gave the market.
    #[test]
    fn a_position_waiting_for_its_listing_is_asked_about_but_not_booked_blind() {
        let (mut e, mut rx, _) = engine();
        let held = pos(dec!(-70), dec!(34.3), dec!(36.3));
        e.seed_rewards(HashMap::from([("C".to_string(), 7.0)]));
        e.await_listing(HashMap::from([("C".to_string(), held)]));
        let now = Utc::now().timestamp_millis();
        assert_eq!(e.due_for_settlement(), ["C"]);
        e.apply_resolutions(&answer(dec!(1)), now);
        assert_eq!(event_kinds(&drain(&mut rx)), ["unsettled"]);
        assert_eq!(e.due_for_settlement(), ["C"]);
        select_market(&mut e);
        drain(&mut rx);
        e.apply_resolutions(&answer(dec!(1)), now);
        assert_eq!(settlements(&drain(&mut rx)), [(dec!(-33.7), 1.0, 7.0)]);
    }

    #[test]
    fn a_settlement_the_full_channel_refused_is_sent_again() {
        let (tx, mut rx) = mpsc::channel(1);
        let cfg = EngineConfig::default();
        let state_tx = watch::channel(Arc::new(empty_state())).0;
        let mut e = Engine::new(cfg, "t".into(), Some(tx), state_tx, broadcast::channel(8).0, watch::channel(Vec::new()).0);
        // The `restored` event fills the channel.
        e.restore(vec![Restored { market: market(), position: pos(dec!(10), dec!(4), dec!(-4)), mid: None }]);
        let now = Utc::now().timestamp_millis();
        e.apply_resolutions(&answer(dec!(1)), now);
        assert!(matches!(rx.try_recv(), Ok(Row::Event { .. })));
        assert!(rx.try_recv().is_err());
        e.on_tick(now + 1000);
        assert_eq!(settlements(&drain(&mut rx)), [(dec!(6), 1.0, 0.0)]);
    }

    #[tokio::test]
    async fn a_lookup_reads_result_and_token_order_and_backs_off_when_refused() {
        use crate::polymarket::connector::canned_client;
        let due = vec!["C".to_string()];
        let row = r#"{"data":[{"condition_id":"C","status":"resolved","payouts":[1000000,0]}]}"#;
        let markets = r#"[{"conditionId":"C","clobTokenIds":"[\"Y\",\"N\"]"}]"#;
        let got = check_resolutions(&canned_client("200 OK", row, markets).await, due.clone()).await;
        assert_eq!(got, Lookup { answers: answer(dec!(1)), back_off: false });
        // No token listing: resolved, but the order stays unshown.
        let got = check_resolutions(&canned_client("200 OK", row, "[]").await, due.clone()).await;
        assert!(matches!(&got.answers[0].1, Resolution::Resolved { tokens, .. } if tokens.is_empty()));
        for status in ["429 Too Many Requests", "503 Service Unavailable"] {
            let got = check_resolutions(&canned_client(status, "{}", "[]").await, due.clone()).await;
            assert!(got.back_off, "{status}");
            assert!(matches!(&got.answers[0].1, Resolution::Pending(why) if why.starts_with("lookup failed: HTTP")), "{got:?}");
        }
        // Waits: an hour, doubled while refused (8 h at most), an hour again after an answer.
        let h = |n: u64| Duration::from_secs(n * 3600);
        assert_eq!(next_settle_wait(SETTLE_POLL, true), h(2));
        assert_eq!(next_settle_wait(h(8), true), h(8));
        assert_eq!(next_settle_wait(h(8), false), h(1));
    }

    #[test]
    fn deselection_keeps_markets_with_inventory() {
        let (mut e, _rx, _) = engine_with_market();
        e.markets.get_mut("C").expect("C").inv = dec!(10);
        e.apply_selection(Vec::new());
        assert!(e.markets.contains_key("C"));
        e.markets.get_mut("C").expect("C").inv = Decimal::ZERO;
        e.apply_selection(Vec::new());
        assert!(e.markets.is_empty());
    }
}
