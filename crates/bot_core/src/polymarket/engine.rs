//! `pm_bot` engine (S5-A01): one task owning every market's book, paper
//! quotes, inventory, guard and rewards accrual. Inputs: WS events, selector
//! results, a 1 s tick. Outputs: store rows, the dashboard state (watch) and
//! encoded WS frames (broadcast). Paper only: quotes live in [`PaperQuotes`].

use std::collections::{BTreeMap, HashMap};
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
use super::connector::{RestClient, WsEvent, WsIn};
use super::paper::{PaperFill, PaperOrder, PaperQuotes};
use super::rewards::{accrual, qmin, score_side, share, Sampler};
use super::selector::{estimate, reject_reason, select, Candidate, SelectorConfig};
use super::store::Row;
use super::strategy::{
    cost_after_fill, targets, worst_loss, Guard, GuardTrigger, InvState, PullReason, StrategyConfig, Target, Targets,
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

    /// cash + inventory x mid (0 inventory -> cash).
    pub fn trade_pnl(&self) -> f64 {
        f(self.cash + self.inv * self.mark().unwrap_or(Decimal::ZERO))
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
        }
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
        let question = self.markets.get(cond).map(|s| s.m.question.clone()).unwrap_or_default();
        info!(market = %question, kind, %detail, "pm event");
        self.send_ws(&PmWsOut::PmEvent(PmEventDto {
            timestamp: ts(now_ms).to_rfc3339(),
            condition_id: cond.to_string(),
            question,
            kind: kind.to_string(),
            detail: detail.clone(),
        }));
        self.row(Row::Event { ts: ts(now_ms), cond: cond.to_string(), kind: kind.to_string(), detail });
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
        let (question, inv) = {
            let Some(s) = self.markets.get_mut(cond) else { return };
            s.cost = cost_after_fill(s.inv, s.cost, fill.side, fill.price, fill.size);
            s.inv += dinv;
            s.cash += dcash;
            s.fills += 1;
            (s.m.question.clone(), s.inv)
        };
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
        let t = if pull.is_some() {
            Targets::default()
        } else {
            let st = InvState {
                inv: s.inv,
                cost: f(s.cost),
                trend_move_c: mid.map_or(0.0, |m| s.guard.trend_move_c(now, m, &cfg)),
            };
            targets(&s.m, &s.book, &st, &cfg)
        };
        let mut rows = Vec::new();
        for side in [BookSide::Bid, BookSide::Ask] {
            let want: Option<Target> = match side {
                BookSide::Bid => t.bid,
                BookSide::Ask => t.ask,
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
                    let why = pull.as_ref().map_or("cap_or_band", PullReason::as_str);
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

    /// Applies a selector result: keeps markets with inventory, adds new ones,
    /// drops the rest (pulling their quotes), resubscribes the WS.
    pub fn apply_selection(&mut self, mut cands: Vec<Candidate>) {
        let now = Utc::now().timestamp_millis();
        let keep: Vec<String> =
            self.markets.iter().filter(|(_, s)| !s.inv.is_zero()).map(|(k, _)| k.clone()).collect();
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
                let est = c.estimate.map_or(String::new(), |e| format!("est share {:.1} %, ${:.1}/day", e.share * 100.0, e.reward_day));
                self.markets.insert(id.clone(), MarketState::new(c.market.clone(), seed_of(&id)));
                self.event(now, &id, "selected", format!("pool ${:.0}/day; {est}", c.market.rewards.rate_per_day));
            }
        }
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

    // ---- clock ------------------------------------------------------------

    /// 1 s housekeeping: time-based guards, rewards samples, periodic rows,
    /// dashboard state.
    pub fn on_tick(&mut self, now: i64) {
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
        let rewards_usd = sum(|m| m.rewards_usd);
        let trade_pnl = sum(|m| m.trade_pnl);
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
            fills: markets.iter().map(|m| m.fills).sum(),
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

    fn engine_with_market_cfg(strategy: StrategyConfig) -> (Engine, mpsc::Receiver<Row>, watch::Receiver<Vec<String>>) {
        let (mut e, rx, assets) = engine_with(strategy);
        let m = market();
        let mut book = YesBook::default();
        book.snapshot(&[(dec!(0.49), dec!(300))], &[(dec!(0.51), dec!(300))], 0);
        let est = estimate(&m, &book, &e.cfg.strategy);
        e.apply_selection(vec![Candidate { market: m, estimate: est, reject: None, selected: false }]);
        (e, rx, assets)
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
        let strat = StrategyConfig { latency_ms: 0, trend_c: 5.0, trend_h: 6.0, ..StrategyConfig::default() };
        let (mut e, _rx, _) = engine_with_market_cfg(strat);
        let t0 = Utc::now().timestamp_millis();
        snapshot(&mut e, t0);
        let s = &e.markets["C"];
        assert!(s.quotes.bid.is_some() && s.quotes.ask.is_some());
        // Two hours later the mid is 0.60: a 10 c rise. Flat, selling YES adds against it.
        e.on_ws(ev(
            WsEvent::Book { asset_id: "Y".into(), bids: vec![(dec!(0.59), dec!(300))], asks: vec![(dec!(0.61), dec!(300))] },
            t0 + 2 * 3_600_000,
        ));
        let s = &e.markets["C"];
        assert_eq!(s.pull, None);
        assert_eq!(s.quotes.bid.as_ref().map(|o| o.price), Some(dec!(0.59)));
        assert!(s.quotes.ask.is_none());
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
