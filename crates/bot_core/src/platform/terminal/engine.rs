//! The terminal engine task (F2-03): owns the [`Account`], turns API commands
//! and market events into paper executions, persists them (write-ahead order
//! rows), manages per-symbol public feeds and publishes WS frames.
//!
//! Single owner, sequential: commands and market events are handled one at a
//! time by [`Engine::run`], so fills, risk state and persistence never race.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dashboard_api::serializers::{
    TmAccountDto, TmBookDto, TmDayStatsDto, TmExecDto, TmFillDto, TmLockDto, TmMarketDto, TmOrderDto, TmOrderResultDto, TmPositionDto,
    TmTradeDto, TmTradesDto, TmWsOut,
};
use dashboard_api::terminal::{encode_ws, DensityParams, TmCommand};
use rust_decimal::Decimal;
use shared_core::market::{
    ExecEvent, ExecKind, Execution, Instrument, InstrumentId, MarketData, MdEvent, MdPayload, OrderRequest, OrderStatus,
    OrderView, Stream, Subscription, VenueId,
};
use shared_core::math::decimal::to_f64;
use sqlx::PgPool;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use super::account::Account;
use super::flow::PrintRing;
use super::{book, store};
use crate::platform::indicators::density::DensityMode;
use crate::platform::indicators::iceberg::IcebergCfg;
use crate::platform::indicators::Print;
use book::FlowCfg;

/// Streams the terminal needs per watched symbol.
pub const STREAMS: [Stream; 6] =
    [Stream::Book, Stream::Trades, Stream::Mark, Stream::Funding, Stream::OpenInterest, Stream::Liquidations];

/// Engine tunables.
#[derive(Debug, Clone)]
pub struct EngineCfg {
    /// A watched symbol without open orders or a position is dropped after this.
    pub idle_drop: chrono::Duration,
    /// Trade frames are batched this long.
    pub trade_batch: Duration,
    /// Top-N levels per side in book frames.
    pub book_levels: usize,
    /// Run the deep local book (`tm_depth`, F2-06) next to each live feed.
    pub deep_book: bool,
}

impl Default for EngineCfg {
    fn default() -> Self {
        Self { idle_drop: chrono::Duration::minutes(5), trade_batch: Duration::from_millis(50), book_levels: 20, deep_book: true }
    }
}

/// Output channels.
pub struct EngineIo {
    pub out_tx: broadcast::Sender<Arc<Vec<u8>>>,
    pub account_tx: watch::Sender<Arc<TmAccountDto>>,
    /// Feed tasks forward market events here (the engine's own input).
    pub md_tx: mpsc::Sender<MdEvent>,
}

/// Where per-symbol feeds come from (`None` in tests: watching only records).
pub type Source = Option<Arc<dyn MarketData>>;

#[derive(Debug, Default, Clone)]
struct MarketCtx {
    mark: Option<Decimal>,
    index: Option<Decimal>,
    funding_rate: Option<Decimal>,
    next_funding: Option<DateTime<Utc>>,
    oi: Option<Decimal>,
    last: Option<Decimal>,
}

pub struct Engine {
    cfg: EngineCfg,
    account: Account,
    pool: Option<PgPool>,
    venue: VenueId,
    instruments: HashMap<String, Instrument>,
    source: Source,
    feeds: HashMap<String, (DateTime<Utc>, Option<JoinHandle<()>>)>,
    trades: HashMap<String, Vec<TmTradeDto>>,
    market: HashMap<String, MarketCtx>,
    /// Deep-book tasks per symbol: ladder step (ticks) + feed/book handles.
    depth: HashMap<String, book::DepthHandle>,
    http: reqwest::Client,
    io: EngineIo,
    /// Live prints for the order-flow API (F2-08).
    prints: Option<Arc<PrintRing>>,
}

fn ms(t: DateTime<Utc>) -> i64 {
    t.timestamp_millis()
}

impl Engine {
    /// Builds the engine; registers every instrument in the paper engine.
    #[must_use]
    pub fn new(
        cfg: EngineCfg,
        mut account: Account,
        pool: Option<PgPool>,
        venue: VenueId,
        instruments: Vec<Instrument>,
        source: Source,
        io: EngineIo,
    ) -> Self {
        for i in &instruments {
            account.exec_mut().register(i.clone());
        }
        let instruments = instruments.into_iter().map(|i| (i.id.symbol.clone(), i)).collect();
        Self {
            cfg,
            account,
            pool,
            venue,
            instruments,
            source,
            feeds: HashMap::new(),
            trades: HashMap::new(),
            market: HashMap::new(),
            depth: HashMap::new(),
            http: reqwest::Client::builder()
                .user_agent("mm-terminal/0.1")
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_default(),
            io,
            prints: None,
        }
    }

    /// Feeds every trade print into `ring` (footprint / profile API).
    pub fn set_prints(&mut self, ring: Arc<PrintRing>) {
        self.prints = Some(ring);
    }

    #[must_use]
    pub const fn account(&self) -> &Account {
        &self.account
    }

    /// Restores positions, open orders and today's risk window from the DB,
    /// then watches every symbol with exposure.
    ///
    /// # Errors
    /// On a DB error.
    pub async fn restore(&mut self, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
        let Some(pool) = self.pool.clone() else { return Ok(()) };
        let r = store::load(&pool, self.account.id(), now.date_naive()).await?;
        info!(positions = r.positions.len(), open_orders = r.open_orders.len(), "terminal state restored");
        for p in r.positions {
            self.account.exec_mut().restore_position(p);
        }
        for o in r.open_orders {
            self.account.exec_mut().restore_order(o, now);
        }
        if let Some(d) = r.day {
            self.account.restore_day(d);
        }
        for s in self.exposed_symbols() {
            self.watch(&s, now).await.ok();
        }
        Ok(())
    }

    fn exposed_symbols(&self) -> BTreeSet<String> {
        let exec = self.account.exec();
        exec.open_orders()
            .into_iter()
            .map(|o| o.req.instrument.symbol)
            .chain(exec.positions().into_iter().filter(|p| !p.qty.is_zero()).map(|p| p.instrument.symbol))
            .collect()
    }

    fn id_of(&self, symbol: &str) -> Option<InstrumentId> {
        self.instruments.get(symbol).map(|i| i.id.clone())
    }

    /// Starts (or refreshes) the feed of a symbol.
    ///
    /// # Errors
    /// Unknown symbol or a connector failure.
    pub async fn watch(&mut self, symbol: &str, now: DateTime<Utc>) -> Result<(), String> {
        let id = self.id_of(symbol).ok_or_else(|| format!("unknown symbol {symbol}"))?;
        if let Some(entry) = self.feeds.get_mut(symbol) {
            entry.0 = now;
            return Ok(());
        }
        let handle = match &self.source {
            Some(src) => {
                let mut rx = src
                    .subscribe(Subscription { instruments: vec![id], streams: STREAMS.to_vec() })
                    .await
                    .map_err(|e| e.to_string())?;
                let tx = self.io.md_tx.clone();
                Some(tokio::spawn(async move {
                    while let Some(ev) = rx.recv().await {
                        if tx.send(ev).await.is_err() {
                            break;
                        }
                    }
                }))
            }
            None => None,
        };
        if handle.is_some() && self.cfg.deep_book {
            let tick = self.instruments.get(symbol).map_or(Decimal::ONE, |i| i.tick_size);
            let h = book::spawn(symbol, tick, self.http.clone(), self.io.out_tx.clone());
            self.depth.insert(symbol.to_string(), h);
        }
        info!(symbol, "terminal feed started");
        self.feeds.insert(symbol.to_string(), (now, handle));
        Ok(())
    }

    /// Sets the deep-book ladder step (ticks; 1/5/10/50, else 1).
    pub fn set_step(&self, symbol: &str, step: u32) {
        if let Some(h) = self.depth.get(symbol) {
            h.shared.step.store(book::clamp_step(step), Ordering::Relaxed);
        }
    }

    /// Sets the density thresholds / iceberg filter of a watched symbol.
    pub fn set_density(&self, symbol: &str, p: &DensityParams) {
        let Some(h) = self.depth.get(symbol) else { return };
        let d = |x: f64| Decimal::try_from(x).unwrap_or_default().max(Decimal::ZERO);
        let density = match p.mode.as_str() {
            "volume" => DensityMode::Volume { k_big: d(p.big), k_huge: d(p.huge) },
            "manual" => DensityMode::Manual { big: d(p.big), huge: d(p.huge) },
            _ => DensityMode::Median { k_big: d(p.big), k_huge: d(p.huge) },
        };
        let base = IcebergCfg::default();
        let iceberg = IcebergCfg {
            mult: p.ice_mult.map_or(base.mult, |m| d(m).max(Decimal::ONE)),
            min_size: p.ice_min.map_or(base.min_size, d),
            ..base
        };
        if let Ok(mut g) = h.shared.flow.lock() {
            *g = FlowCfg { density, iceberg };
        }
    }

    fn drop_idle(&mut self, now: DateTime<Utc>) {
        let keep = self.exposed_symbols();
        let idle: Vec<String> = self
            .feeds
            .iter()
            .filter(|(s, (seen, _))| !keep.contains(*s) && now - *seen > self.cfg.idle_drop)
            .map(|(s, _)| s.clone())
            .collect();
        for s in idle {
            if let Some((_, Some(h))) = self.feeds.remove(&s) {
                h.abort();
            }
            if let Some(h) = self.depth.remove(&s) {
                h.tasks.iter().for_each(JoinHandle::abort);
            }
            self.market.remove(&s);
            self.trades.remove(&s);
            if let Some(r) = &self.prints {
                r.drop_symbol(&s);
            }
            info!(symbol = %s, "terminal feed dropped (idle)");
        }
    }

    fn publish(&self, msg: &TmWsOut) {
        if let Some(bytes) = encode_ws(msg) {
            let _ = self.io.out_tx.send(bytes);
        }
    }

    /// Current account DTO.
    #[must_use]
    pub fn account_dto(&self) -> TmAccountDto {
        let s = self.account.snapshot();
        TmAccountDto {
            account: s.account,
            deposit: to_f64(s.deposit),
            fee_tier: s.fee_tier,
            balance: to_f64(s.balance),
            unrealized: to_f64(s.unrealized),
            equity: to_f64(s.equity),
            day: s.day.to_string(),
            day_start_equity: to_f64(s.day_start_equity),
            daily_pnl: to_f64(s.daily_pnl),
            daily_loss_limit: to_f64(s.daily_loss_limit),
            daily_profit_lock: s.daily_profit_lock.map(to_f64),
            lock: s.lock.map(|l| TmLockDto { at: ms(l.at), reason: l.reason, until: ms(l.until) }),
            killed: s.killed,
            positions: s
                .positions
                .into_iter()
                .filter(|p| !p.position.qty.is_zero())
                .map(|p| TmPositionDto {
                    symbol: p.position.instrument.symbol.clone(),
                    qty: to_f64(p.position.qty),
                    avg_entry: to_f64(p.position.avg_entry),
                    mark: p.mark.map(to_f64),
                    unrealized: to_f64(p.unrealized),
                    realized: to_f64(p.position.realized),
                    fees: to_f64(p.position.fees),
                    funding: to_f64(p.position.funding),
                    notional: to_f64(p.notional),
                })
                .collect(),
            open_orders: s.open_orders.iter().map(TmOrderDto::from).collect(),
            watched: {
                let mut w: Vec<String> = self.feeds.keys().cloned().collect();
                w.sort();
                w
            },
        }
    }

    fn publish_account(&self) {
        let dto = self.account_dto();
        self.publish(&TmWsOut::TmAccount(dto.clone()));
        let _ = self.io.account_tx.send(Arc::new(dto));
    }

    /// Persists and publishes engine events.
    async fn emit(&mut self, events: &[ExecEvent]) {
        if events.is_empty() {
            return;
        }
        if let Some(pool) = &self.pool {
            let exec = self.account.exec();
            let ids: BTreeSet<&str> = events.iter().map(|e| e.client_id.as_str()).collect();
            let orders: Vec<OrderView> = ids.into_iter().filter_map(|id| exec.order(id)).collect();
            let insts: BTreeSet<&InstrumentId> =
                events.iter().filter(|e| matches!(e.kind, ExecKind::Fill(_))).map(|e| &e.instrument).collect();
            let positions: Vec<_> = insts.into_iter().map(|i| exec.position(i)).collect();
            if let Err(e) = store::record(pool, self.account.id(), events, &orders, &positions).await {
                error!(error = %e, "terminal: persisting executions failed");
            }
        }
        for e in events {
            self.publish(&TmWsOut::TmExec(TmExecDto::from(e)));
        }
        self.publish_account();
        self.persist_day().await;
    }

    async fn persist_day(&mut self) {
        if !self.account.take_day_dirty() {
            return;
        }
        if let Some(pool) = &self.pool {
            let d = self.account.risk_day().clone();
            if let Err(e) = store::upsert_risk_day(pool, self.account.id(), &d).await {
                warn!(error = %e, "terminal: risk day not persisted");
            }
            if let Some(l) = &d.lock {
                let detail = serde_json::json!({ "reason": l.reason, "until": l.until });
                store::log_event(pool, self.account.id(), l.at, "lock", None, &detail).await.ok();
            }
        }
    }

    fn order_dto(&self, client_id: &str, reason: Option<String>) -> Option<TmOrderDto> {
        self.account.exec().order(client_id).map(|v| TmOrderDto { reason, ..TmOrderDto::from(&v) })
    }

    fn result(&self, events: &[ExecEvent], client_id: Option<&str>) -> TmOrderResultDto {
        let reject = events.iter().find_map(|e| match &e.kind {
            ExecKind::Reject { reason } => Some(reason.clone()),
            _ => None,
        });
        TmOrderResultDto {
            ok: reject.is_none(),
            reason: reject.clone(),
            replayed: false,
            order: client_id.and_then(|id| self.order_dto(id, reject)),
            events: events.iter().map(TmExecDto::from).collect(),
        }
    }

    async fn replay(&self, client_id: &str) -> TmOrderResultDto {
        let mut order = self.order_dto(client_id, None);
        if order.is_none() {
            if let Some(pool) = &self.pool {
                if let Ok(Some(s)) = store::get_order(pool, self.account.id(), client_id).await {
                    order = Some(TmOrderDto { reason: s.reason, ..TmOrderDto::from(&s.view) });
                }
            }
        }
        let ok = order.as_ref().is_some_and(|o| o.status != "rejected");
        let reason = order.as_ref().and_then(|o| o.reason.clone());
        TmOrderResultDto { ok, reason, replayed: true, order, events: Vec::new() }
    }

    async fn refuse(&mut self, req: &OrderRequest, reason: String, now: DateTime<Utc>) -> TmOrderResultDto {
        if let Some(pool) = &self.pool {
            if let Err(e) = store::record_reject(pool, self.account.id(), &req.client_id, &reason, now).await {
                warn!(error = %e, "terminal: reject not persisted");
            }
        }
        let order = OrderView {
            req: req.clone(),
            status: OrderStatus::Rejected,
            filled_qty: Decimal::ZERO,
            avg_price: None,
            queue_ahead: None,
            created_at: now,
            updated_at: now,
        };
        TmOrderResultDto {
            ok: false,
            reason: Some(reason.clone()),
            replayed: false,
            order: Some(TmOrderDto { reason: Some(reason), ..TmOrderDto::from(&order) }),
            events: Vec::new(),
        }
    }

    /// Write-ahead row, risk gate, engine, persistence.
    async fn submit(&mut self, req: OrderRequest, now: DateTime<Utc>) -> TmOrderResultDto {
        if self.instruments.get(&req.instrument.symbol).is_none_or(|i| i.id != req.instrument) {
            return TmOrderResultDto { ok: false, reason: Some(format!("unknown instrument {}", req.instrument)), ..TmOrderResultDto::default() };
        }
        let fresh = match &self.pool {
            Some(pool) => match store::insert_order(pool, self.account.id(), &req, now).await {
                Ok(f) => f,
                Err(e) => {
                    error!(error = %e, "terminal: write-ahead insert failed; order refused");
                    return TmOrderResultDto { ok: false, reason: Some("storage unavailable".into()), ..TmOrderResultDto::default() };
                }
            },
            None => self.account.exec().order(&req.client_id).is_none(),
        };
        if !fresh {
            return self.replay(&req.client_id).await;
        }
        self.watch(&req.instrument.symbol, now).await.ok();
        match self.account.submit(req.clone(), now) {
            Ok(events) => {
                self.emit(&events).await;
                self.result(&events, Some(&req.client_id))
            }
            Err(reason) => self.refuse(&req, reason, now).await,
        }
    }

    /// Handles one API command.
    pub async fn on_command(&mut self, cmd: TmCommand, now: DateTime<Utc>) {
        match cmd {
            TmCommand::Submit { req, reply } => {
                let r = self.submit(req, now).await;
                let _ = reply.send(r);
            }
            TmCommand::Cancel { client_id, reply } => {
                let events = self.account.cancel(&client_id, now);
                self.emit(&events).await;
                let mut r = self.result(&events, Some(&client_id));
                if r.order.is_none() {
                    r = TmOrderResultDto { ok: false, reason: Some("unknown order".into()), ..r };
                }
                let _ = reply.send(r);
            }
            TmCommand::CancelAll { symbol, reply } => {
                let id = symbol.as_deref().and_then(|s| self.id_of(s));
                if symbol.is_some() && id.is_none() {
                    let _ = reply.send(TmOrderResultDto { ok: false, reason: Some("unknown symbol".into()), ..TmOrderResultDto::default() });
                    return;
                }
                let events = self.account.cancel_all(id.as_ref(), now);
                self.emit(&events).await;
                let _ = reply.send(self.result(&events, None));
            }
            TmCommand::Close { symbol, client_id, reply } => {
                let r = self.position_cmd(&symbol, client_id, now, false).await;
                let _ = reply.send(r);
            }
            TmCommand::Reverse { symbol, client_id, reply } => {
                let r = self.position_cmd(&symbol, client_id, now, true).await;
                let _ = reply.send(r);
            }
            TmCommand::Watch { symbol, step, density, reply } => {
                let r = self.watch(&symbol, now).await;
                if let (Ok(()), Some(st)) = (&r, step) {
                    self.set_step(&symbol, st);
                }
                if let (Ok(()), Some(dp)) = (&r, &density) {
                    self.set_density(&symbol, dp);
                }
                if r.is_ok() {
                    self.publish_account();
                }
                let _ = reply.send(r);
            }
            TmCommand::Orders { limit, reply } => {
                let list = match &self.pool {
                    Some(pool) => store::recent_orders(pool, self.account.id(), limit).await.map_or_else(
                        |e| {
                            warn!(error = %e, "terminal: orders query failed");
                            Vec::new()
                        },
                        |v| v.iter().map(|s| TmOrderDto { reason: s.reason.clone(), ..TmOrderDto::from(&s.view) }).collect(),
                    ),
                    None => self.account.exec().open_orders().iter().map(TmOrderDto::from).collect(),
                };
                let _ = reply.send(list);
            }
            TmCommand::Fills { hours, reply } => {
                let list = match &self.pool {
                    Some(pool) => store::fills(pool, self.account.id(), now - chrono::Duration::hours(hours), 1000)
                        .await
                        .map(|v| {
                            v.into_iter()
                                .map(|f| TmFillDto {
                                    ts: ms(f.ts),
                                    client_id: f.client_id,
                                    symbol: f.instrument.split(':').nth(1).unwrap_or_default().to_string(),
                                    side: f.side,
                                    price: to_f64(f.price),
                                    qty: to_f64(f.qty),
                                    role: f.role,
                                    fee: to_f64(f.fee),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                let _ = reply.send(list);
            }
            TmCommand::DayStats { reply } => {
                let cs: HashMap<String, Decimal> = self.instruments.iter().map(|(k, i)| (k.clone(), i.contract_size)).collect();
                let dto = match &self.pool {
                    Some(pool) => super::journal::day_stats_dto(pool, self.account.id(), now, &cs).await.unwrap_or_else(|e| {
                        warn!(error = %e, "day stats failed");
                        TmDayStatsDto { day: now.date_naive().to_string(), ..TmDayStatsDto::default() }
                    }),
                    None => TmDayStatsDto { day: now.date_naive().to_string(), ..TmDayStatsDto::default() },
                };
                let _ = reply.send(dto);
            }
        }
    }

    async fn position_cmd(&mut self, symbol: &str, client_id: String, now: DateTime<Utc>, reverse: bool) -> TmOrderResultDto {
        let Some(id) = self.id_of(symbol) else {
            return TmOrderResultDto { ok: false, reason: Some(format!("unknown symbol {symbol}")), ..TmOrderResultDto::default() };
        };
        let q = self.account.exec().position(&id).qty;
        if q.is_zero() {
            return TmOrderResultDto { ok: false, reason: Some("no position".into()), ..TmOrderResultDto::default() };
        }
        // Same write-ahead + gate path as a plain order.
        let side = if q > Decimal::ZERO { shared_core::types::Side::Sell } else { shared_core::types::Side::Buy };
        let qty = if reverse { q.abs() * Decimal::TWO } else { q.abs() };
        let req = OrderRequest {
            client_id,
            instrument: id,
            side,
            qty,
            kind: shared_core::market::OrderKind::Market,
            tif: shared_core::market::Tif::Ioc,
            reduce_only: !reverse,
        };
        self.submit(req, now).await
    }

    /// Handles one market event.
    pub async fn on_md(&mut self, ev: &MdEvent) {
        let symbol = ev.instrument.symbol.clone();
        match &ev.payload {
            MdPayload::Book(b) => {
                let n = self.cfg.book_levels;
                let side = |v: &[shared_core::types::Level]| v.iter().take(n).map(|l| (to_f64(l.price), to_f64(l.size))).collect();
                self.publish(&TmWsOut::TmBook(TmBookDto { symbol: symbol.clone(), ts: ms(ev.ts_exchange), bids: side(&b.bids), asks: side(&b.asks) }));
            }
            MdPayload::Trade(t) => {
                self.market.entry(symbol.clone()).or_default().last = Some(t.price);
                if let Some(r) = &self.prints {
                    let buy = t.aggressor == shared_core::types::Side::Buy;
                    r.push(&symbol, Print { ts: ms(ev.ts_exchange), price: t.price, qty: t.qty, buy });
                }
                if let Some(h) = self.depth.get(&symbol) {
                    let buy = t.aggressor == shared_core::types::Side::Buy;
                    let _ = h.prints.try_send(Print { ts: ms(ev.ts_exchange), price: t.price, qty: t.qty, buy });
                }
                self.trades.entry(symbol.clone()).or_default().push(TmTradeDto {
                    ts: ms(ev.ts_exchange),
                    price: to_f64(t.price),
                    qty: to_f64(t.qty),
                    side: if t.aggressor == shared_core::types::Side::Buy { "BUY" } else { "SELL" }.into(),
                    liq: false,
                });
            }
            MdPayload::Liquidation(l) => {
                self.trades.entry(symbol.clone()).or_default().push(TmTradeDto {
                    ts: ms(ev.ts_exchange),
                    price: to_f64(l.price),
                    qty: to_f64(l.qty),
                    side: if l.side == shared_core::types::Side::Buy { "BUY" } else { "SELL" }.into(),
                    liq: true,
                });
            }
            MdPayload::Mark(m) => {
                let c = self.market.entry(symbol.clone()).or_default();
                c.mark = Some(m.mark);
                c.index = m.index;
            }
            MdPayload::Funding(f) if f.predicted => {
                let c = self.market.entry(symbol.clone()).or_default();
                c.funding_rate = Some(f.rate);
                c.next_funding = f.funding_time;
            }
            MdPayload::OpenInterest(o) => {
                self.market.entry(symbol.clone()).or_default().oi = Some(o.qty);
                if let Some(r) = &self.prints {
                    r.push_oi(&symbol, ms(ev.ts_exchange), o.qty);
                }
            }
            MdPayload::Funding(_) | MdPayload::Bbo(_) | MdPayload::Gap(_) => {}
        }
        let events = self.account.on_market(ev);
        self.emit(&events).await;
    }

    /// Flushes batched trades (every `trade_batch`).
    pub fn flush_trades(&mut self) {
        for (symbol, trades) in &mut self.trades {
            if !trades.is_empty() {
                let batch = std::mem::take(trades);
                if let Some(bytes) = encode_ws(&TmWsOut::TmTrades(TmTradesDto { symbol: symbol.clone(), trades: batch })) {
                    let _ = self.io.out_tx.send(bytes);
                }
            }
        }
    }

    /// Once a second: latency timers, day roll / lock, market frames,
    /// account frame, idle feeds; positions saved every minute (funding).
    pub async fn on_second(&mut self, now: DateTime<Utc>, save_positions: bool) {
        let events = self.account.tick(now);
        self.emit(&events).await;
        self.persist_day().await;
        for (symbol, c) in &self.market {
            self.publish(&TmWsOut::TmMarket(TmMarketDto {
                symbol: symbol.clone(),
                ts: ms(now),
                mark: c.mark.map(to_f64),
                index: c.index.map(to_f64),
                funding_rate: c.funding_rate.map(to_f64),
                next_funding: c.next_funding.map(ms),
                oi: c.oi.map(to_f64),
                last: c.last.map(to_f64),
            }));
        }
        self.publish_account();
        self.drop_idle(now);
        if save_positions {
            if let Some(pool) = &self.pool {
                let ps = self.account.exec().positions();
                if let Err(e) = store::save_positions(pool, self.account.id(), &ps, now).await {
                    warn!(error = %e, "terminal: positions not saved");
                }
            }
        }
    }

    /// Main loop: commands, market events, timers. Returns when the command
    /// channel closes.
    pub async fn run(mut self, mut cmd_rx: mpsc::Receiver<TmCommand>, mut md_rx: mpsc::Receiver<MdEvent>) {
        let mut batch = tokio::time::interval(self.cfg.trade_batch);
        let mut second = tokio::time::interval(Duration::from_secs(1));
        let mut ticks: u64 = 0;
        self.publish_account();
        loop {
            tokio::select! {
                Some(cmd) = cmd_rx.recv() => self.on_command(cmd, Utc::now()).await,
                Some(ev) = md_rx.recv() => self.on_md(&ev).await,
                _ = batch.tick() => self.flush_trades(),
                _ = second.tick() => {
                    ticks += 1;
                    self.on_second(Utc::now(), ticks.is_multiple_of(60)).await;
                }
                else => break,
            }
        }
        info!(venue = %self.venue, "terminal engine stopped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::exec::{FeeBook, PaperConfig, PaperExecution};
    use crate::platform::terminal::RiskCfg;
    use rust_decimal_macros::dec;
    use shared_core::market::{BookSnapshot, InstrumentStatus, Kind, OrderKind, Tif, TradePrint};
    use shared_core::types::{Level, Side};
    use tokio::sync::oneshot;

    fn btc() -> InstrumentId {
        InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap()
    }

    fn engine() -> (Engine, broadcast::Receiver<Arc<Vec<u8>>>) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
        let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
        let exec = PaperExecution::new(
            PaperConfig { order_latency: chrono::Duration::zero(), cancel_latency: chrono::Duration::zero(), retain_terminal: 100 },
            fees,
        );
        let account = Account::new("t".into(), dec!(10000), exec, RiskCfg::default(), Utc::now());
        let inst = Instrument {
            id: btc(),
            base: "BTC".into(),
            quote: "USDT".into(),
            settle: "USDT".into(),
            tick_size: dec!(0.1),
            lot_size: dec!(0.001),
            min_notional: Some(dec!(5)),
            contract_size: dec!(1),
            funding_interval_h: Some(8),
            status: InstrumentStatus::Trading,
            listed_at: None,
        };
        let (out_tx, out_rx) = broadcast::channel(1024);
        let (account_tx, _) = watch::channel(Arc::new(TmAccountDto::default()));
        let (md_tx, _) = mpsc::channel(8);
        let e = Engine::new(EngineCfg::default(), account, None, btc().venue, vec![inst], None, EngineIo { out_tx, account_tx, md_tx });
        (e, out_rx)
    }

    fn md(payload: MdPayload) -> MdEvent {
        let now = Utc::now();
        MdEvent { instrument: btc(), ts_exchange: now, ts_local: now, payload }
    }

    async fn submit(e: &mut Engine, req: OrderRequest) -> TmOrderResultDto {
        let (tx, rx) = oneshot::channel();
        e.on_command(TmCommand::Submit { req, reply: tx }, Utc::now()).await;
        rx.await.unwrap()
    }

    fn req(id: &str, side: Side, qty: Decimal, kind: OrderKind) -> OrderRequest {
        OrderRequest { client_id: id.into(), instrument: btc(), side, qty, kind, tif: Tif::Gtc, reduce_only: false }
    }

    fn types(rx: &mut broadcast::Receiver<Arc<Vec<u8>>>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(b) = rx.try_recv() {
            let v: serde_json::Value = rmp_serde::from_slice(&b).unwrap();
            out.push(v["type"].as_str().unwrap().to_string());
        }
        out
    }

    #[tokio::test]
    async fn should_fill_publish_and_replay_idempotently() {
        let (mut e, mut rx) = engine();
        e.on_md(&md(MdPayload::Book(BookSnapshot {
            bids: vec![Level::new(dec!(100000), dec!(2))],
            asks: vec![Level::new(dec!(100000.1), dec!(2))],
            sequence: None,
        })))
        .await;
        let r = submit(&mut e, req("a1", Side::Buy, dec!(0.01), OrderKind::Market)).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(r.order.as_ref().unwrap().status, "filled");
        assert!(r.events.iter().any(|x| x.kind == "fill" && x.role.as_deref() == Some("taker")));
        let again = submit(&mut e, req("a1", Side::Buy, dec!(0.01), OrderKind::Market)).await;
        assert!(again.replayed && again.ok);
        assert_eq!(e.account().exec().position(&btc()).qty, dec!(0.01));
        let t = types(&mut rx);
        assert!(t.contains(&"tm_book".to_string()) && t.contains(&"tm_exec".to_string()) && t.contains(&"tm_account".to_string()));
        let dto = e.account_dto();
        assert_eq!(dto.positions.len(), 1);
        assert_eq!(dto.watched, vec!["BTCUSDT".to_string()]);
    }

    #[tokio::test]
    async fn should_refuse_by_risk_and_unknown_symbol_and_close() {
        let (mut e, mut rx) = engine();
        e.on_md(&md(MdPayload::Book(BookSnapshot {
            bids: vec![Level::new(dec!(100000), dec!(50))],
            asks: vec![Level::new(dec!(100000.1), dec!(50))],
            sequence: None,
        })))
        .await;
        // 20x of 10k = 200k = 2 BTC; 3 BTC is refused before the engine
        let r = submit(&mut e, req("big", Side::Buy, dec!(3), OrderKind::Market)).await;
        assert!(!r.ok);
        assert!(r.reason.unwrap().contains("position would be"));
        assert_eq!(r.order.unwrap().status, "rejected");
        let mut other = req("x", Side::Buy, dec!(1), OrderKind::Market);
        other.instrument = InstrumentId::new(btc().venue, "NOPEUSDT", Kind::Perp).unwrap();
        assert!(!submit(&mut e, other).await.ok);
        submit(&mut e, req("o", Side::Buy, dec!(0.5), OrderKind::Market)).await;
        let (tx, rx2) = oneshot::channel();
        e.on_command(TmCommand::Close { symbol: "BTCUSDT".into(), client_id: "c".into(), reply: tx }, Utc::now()).await;
        assert!(rx2.await.unwrap().ok);
        assert!(e.account().exec().position(&btc()).qty.is_zero());
        // trades are batched
        e.on_md(&md(MdPayload::Trade(TradePrint { price: dec!(100000), qty: dec!(0.1), aggressor: Side::Sell, trade_id: "1".into() }))).await;
        types(&mut rx);
        e.flush_trades();
        assert_eq!(types(&mut rx), vec!["tm_trades".to_string()]);
    }
}
