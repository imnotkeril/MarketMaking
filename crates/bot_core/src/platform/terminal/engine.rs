//! The terminal engine task (F2-03): owns the [`Account`], turns API commands
//! and market events into paper executions, persists them (write-ahead order
//! rows), manages per-symbol public feeds and publishes WS frames.
//!
//! Single owner, sequential: commands and market events are handled one at a
//! time by [`Engine::run`], so fills, risk state and persistence never race.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dashboard_api::serializers::{
    TmAccountDto, TmAlertDto, TmAlertResultDto, TmBookDto, TmDayStatsDto, TmExecDto, TmFillDto, TmLockDto, TmMarketDto, TmOrderDto, TmOrderResultDto, TmPositionDto,
    TmTradeDto, TmTradesDto, TmWsOut,
};
use dashboard_api::terminal::{encode_ws, AlertRule, DensityParams, TmCommand, WatchError};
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

use super::account::{Account, STOP_PREFIX};
use super::alerts::{Alert, Alerts, MAX_ALERTS};
use super::density_scan::DensityScan;
use super::flow::PrintRing;
use super::{book, store};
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
    /// Symbols watched at the same time (S-04); symbols with an open order or a
    /// position are never refused, but take a slot.
    pub max_watched: usize,
    /// New feeds a minute (S-04); symbols with exposure neither wait nor count.
    pub max_new_per_min: usize,
}

impl Default for EngineCfg {
    fn default() -> Self {
        Self {
            idle_drop: chrono::Duration::minutes(5),
            trade_batch: Duration::from_millis(50),
            book_levels: 20,
            deep_book: true,
            max_watched: 20,
            max_new_per_min: 10,
        }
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
    /// When the feeds charged to `max_new_per_min` were started (last minute).
    new_feeds: VecDeque<DateTime<Utc>>,
    trades: HashMap<String, Vec<TmTradeDto>>,
    market: HashMap<String, MarketCtx>,
    /// Deep-book tasks per symbol: ladder step (ticks) + feed/book handles.
    depth: HashMap<String, book::DepthHandle>,
    http: reqwest::Client,
    io: EngineIo,
    /// Live prints for the order-flow API (F2-08).
    prints: Option<Arc<PrintRing>>,
    scan: Option<Arc<DensityScan>>,
    alerts: Alerts,
    /// After a failed write: no alert is stored before this.
    alerts_wait: Option<DateTime<Utc>>,
}

/// Pause after an alert could not be stored, seconds: without a database every try holds the engine (fills, stops) for the acquire timeout.
const ALERT_RETRY_S: i64 = 10;

fn ms(t: DateTime<Utc>) -> i64 {
    t.timestamp_millis()
}

fn with_stop(v: &OrderView, stop: Option<Decimal>) -> TmOrderDto {
    TmOrderDto { protective: v.req.client_id.starts_with(STOP_PREFIX), stop: stop.map(to_f64), ..TmOrderDto::from(v) }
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
            new_feeds: VecDeque::new(),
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
            scan: None,
            alerts: Alerts::default(),
            alerts_wait: None,
        }
    }

    /// Feeds every trade print into `ring` (footprint / profile API).
    pub fn set_prints(&mut self, ring: Arc<PrintRing>) {
        self.prints = Some(ring);
    }

    /// Gives the full books of watched symbols to the density screener (TERM-05).
    pub fn set_scan(&mut self, scan: Arc<DensityScan>) {
        self.scan = Some(scan);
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
        let mut r = store::load(&pool, self.account.id(), now.date_naive()).await?;
        info!(positions = r.positions.len(), open_orders = r.open_orders.len(), "terminal state restored");
        let orders = r.open_orders.into_iter().map(|o| {
            let stop = r.stops.remove(&o.req.client_id);
            (o, stop)
        });
        self.account.restore_with_stops(r.positions, orders.collect(), now);
        self.persist(&[], now).await;
        if let Some(d) = r.day {
            self.account.restore_day(d);
        }
        for s in self.exposed_symbols() {
            self.watch(&s, now).await.ok();
        }
        // Their feeds come one by one with the timer, within the limits of new feeds.
        self.alerts = Alerts::restored(store::load_alerts(&pool, self.account.id()).await?);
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

    /// Room for one more feed (S-04): every feed costs venue REST weight, and a
    /// ban of the host IP would also stop the other services on it. A passed
    /// check is charged to the rate.
    fn admit(&mut self, now: DateTime<Utc>) -> Result<(), WatchError> {
        self.drop_idle(now);
        let (cap, rate) = (self.cfg.max_watched, self.cfg.max_new_per_min);
        if self.feeds.len() >= cap {
            let mins = self.cfg.idle_drop.num_minutes();
            let held = self.alerts.symbols().into_iter().filter(|s| self.feeds.contains_key(*s)).count();
            let held = if held > 0 { format!("; {held} of them have an armed alert and stay") } else { String::new() };
            return Err(WatchError::Limit(format!("{} symbols are watched (limit {cap}), an unused one is freed after {mins} min{held}", self.feeds.len())));
        }
        let minute = chrono::Duration::minutes(1);
        while self.new_feeds.front().is_some_and(|t| *t <= now - minute) {
            self.new_feeds.pop_front();
        }
        if self.new_feeds.len() >= rate {
            let wait = self.new_feeds.front().map_or(60, |t| (*t + minute - now).num_seconds().max(1));
            return Err(WatchError::Limit(format!("above {rate} new symbols a minute, retry in {wait} s")));
        }
        self.new_feeds.push_back(now);
        Ok(())
    }

    /// Starts (or refreshes) the feed of a symbol. Symbols with an open order or
    /// a position are outside the limits: without a feed they could not fill.
    ///
    /// # Errors
    /// Unknown symbol, a connector failure, or a limit of new feeds.
    pub async fn watch(&mut self, symbol: &str, now: DateTime<Utc>) -> Result<(), WatchError> {
        let id = self.id_of(symbol).ok_or_else(|| WatchError::Other(format!("unknown symbol {symbol}")))?;
        if let Some(entry) = self.feeds.get_mut(symbol) {
            entry.0 = now;
            return Ok(());
        }
        if !self.exposed_symbols().contains(symbol) {
            self.admit(now)?;
        }
        let handle = match &self.source {
            Some(src) => {
                let mut rx = src
                    .subscribe(Subscription { instruments: vec![id], streams: STREAMS.to_vec() })
                    .await
                    .map_err(|e| WatchError::Other(e.to_string()))?;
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
            let h = book::spawn(symbol, tick, self.http.clone(), self.io.out_tx.clone(), self.scan.clone());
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
        let density = book::density_mode(&p.mode, d(p.big), d(p.huge));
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
        let mut keep = self.exposed_symbols();
        keep.extend(self.alerts.symbols().into_iter().map(str::to_owned));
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
                    stop: self.account.protection(&p.position.instrument).and_then(|s| TmOrderDto::from(&s).trigger),
                    stop_note: self.account.stop_note(&p.position.instrument).map(str::to_owned),
                })
                .collect(),
            open_orders: s.open_orders.iter().map(|o| self.view_dto(o)).collect(),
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
        let Some(last) = events.last() else { return };
        self.persist(events, last.ts).await;
        for e in events {
            self.publish(&TmWsOut::TmExec(TmExecDto::from(e)));
        }
        self.publish_account();
        self.persist_day().await;
    }

    /// Stores events, the orders and positions they touched and the protecting
    /// stops that changed (TERM-01); stops whose write failed come again.
    async fn persist(&mut self, events: &[ExecEvent], now: DateTime<Utc>) {
        for (id, text) in self.account.take_stop_alerts() {
            warn!(instrument = %id, "terminal: {text}");
            if let Some(pool) = &self.pool {
                let detail = serde_json::json!({ "instrument": id.to_string(), "text": text });
                store::log_event(pool, self.account.id(), now, "stop_alert", None, &detail).await.ok();
            }
        }
        let stops = self.account.take_changed_stops();
        if events.is_empty() && stops.is_empty() {
            return;
        }
        if let Some(pool) = &self.pool {
            let exec = self.account.exec();
            let ids: BTreeSet<&str> = events.iter().map(|e| e.client_id.as_str()).collect();
            let orders: Vec<OrderView> = ids.into_iter().filter_map(|id| exec.order(id)).collect();
            let insts: BTreeSet<&InstrumentId> =
                events.iter().filter(|e| matches!(e.kind, ExecKind::Fill(_))).map(|e| &e.instrument).collect();
            let positions: Vec<_> = insts.into_iter().map(|i| exec.position(i)).collect();
            if let Err(e) = store::record_with_stops(pool, self.account.id(), events, &orders, &positions, &stops).await {
                error!(error = %e, "terminal: persisting executions failed");
                self.account.stops_not_stored(&stops);
            }
        }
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

    /// An order with what the page shows about stops (TERM-01).
    fn view_dto(&self, v: &OrderView) -> TmOrderDto {
        with_stop(v, self.account.asked_stop(&v.req.client_id))
    }

    fn order_dto(&self, client_id: &str, reason: Option<String>) -> Option<TmOrderDto> {
        self.account.exec().order(client_id).map(|v| TmOrderDto { reason, ..self.view_dto(&v) })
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
                    order = Some(TmOrderDto { reason: s.reason, ..with_stop(&s.view, s.stop) });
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
            triggered: false,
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
    async fn submit(&mut self, req: OrderRequest, stop: Option<Decimal>, now: DateTime<Utc>) -> TmOrderResultDto {
        if self.instruments.get(&req.instrument.symbol).is_none_or(|i| i.id != req.instrument) {
            return TmOrderResultDto { ok: false, reason: Some(format!("unknown instrument {}", req.instrument)), ..TmOrderResultDto::default() };
        }
        let fresh = match &self.pool {
            Some(pool) => match store::insert_order_with_stop(pool, self.account.id(), &req, stop, now).await {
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
        let r = match self.account.submit_with_stop(req.clone(), stop, now) {
            Ok(events) => {
                self.emit(&events).await;
                self.result(&events, Some(&req.client_id))
            }
            Err(reason) => self.refuse(&req, reason, now).await,
        };
        // After the order: an accepted one is exposure and gets its feed above the limits too.
        self.watch(&req.instrument.symbol, now).await.ok();
        r
    }

    /// Handles one API command.
    pub async fn on_command(&mut self, cmd: TmCommand, now: DateTime<Utc>) {
        match cmd {
            TmCommand::Submit { req, stop, reply } => {
                let r = self.submit(req, stop, now).await;
                let _ = reply.send(r);
            }
            TmCommand::SetStop { symbol, price, reply } => {
                let r = self.set_stop(&symbol, price, now).await;
                let _ = reply.send(r);
            }
            TmCommand::Cancel { client_id, reply } => {
                let r = self.cancel(&client_id, now).await;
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
                        |v| v.iter().map(|s| TmOrderDto { reason: s.reason.clone(), ..with_stop(&s.view, s.stop) }).collect(),
                    ),
                    None => self.account.exec().open_orders().iter().map(|o| self.view_dto(o)).collect(),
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
                // Off the engine loop: the read covers up to 50 000 fills (R-04).
                let empty = TmDayStatsDto { day: now.date_naive().to_string(), ..TmDayStatsDto::default() };
                let Some(pool) = self.pool.clone() else {
                    let _ = reply.send(empty);
                    return;
                };
                let cs: HashMap<String, Decimal> = self.instruments.iter().map(|(k, i)| (k.clone(), i.contract_size)).collect();
                let account = self.account.id().to_string();
                tokio::spawn(async move {
                    let dto = super::journal::day_stats_dto(&pool, &account, now, &cs).await.unwrap_or_else(|e| {
                        warn!(error = %e, "day stats failed");
                        empty
                    });
                    let _ = reply.send(dto);
                });
            }
            cmd @ (TmCommand::Alerts { .. } | TmCommand::AddAlert { .. } | TmCommand::ArmAlert { .. } | TmCommand::DeleteAlert { .. }) => self.on_alert_command(cmd, now).await,
        }
    }

    async fn on_alert_command(&mut self, cmd: TmCommand, now: DateTime<Utc>) {
        match cmd {
            TmCommand::Alerts { reply } => {
                let _ = reply.send(self.alert_dtos());
            }
            TmCommand::AddAlert { id, symbol, rule, note, reply } => {
                let r = self.add_alert(id, symbol, rule, note, now).await;
                let _ = reply.send(r);
            }
            TmCommand::ArmAlert { id, reply } => {
                let r = self.arm_alert(&id, now).await;
                let _ = reply.send(r);
            }
            TmCommand::DeleteAlert { id, reply } => {
                let r = self.delete_alert(&id).await;
                let _ = reply.send(r);
            }
            _ => {}
        }
    }

    fn alert_dtos(&self) -> Vec<TmAlertDto> {
        self.alerts.all().iter().map(|a| a.dto(self.feeds.contains_key(&a.symbol))).collect()
    }

    fn publish_alerts(&self) {
        self.publish(&TmWsOut::TmAlerts(self.alert_dtos()));
    }

    fn alert_result(&self, id: &str) -> TmAlertResultDto {
        let alert = self.alerts.get(id).map(|a| a.dto(self.feeds.contains_key(&a.symbol)));
        TmAlertResultDto { ok: true, reason: None, alert }
    }

    /// Opens the feed, stores the alert and arms it; nothing is armed that is not watched and stored.
    async fn arm(&mut self, mut a: Alert, now: DateTime<Utc>) -> TmAlertResultDto {
        let no = |reason: String| TmAlertResultDto { ok: false, reason: Some(reason), alert: None };
        if let Err(WatchError::Limit(r) | WatchError::Other(r)) = self.watch(&a.symbol, now).await {
            return no(format!("{} cannot be watched: {r}", a.symbol));
        }
        // After the watch, which may have dropped an idle feed with its last price.
        a.seen.price = self.market.get(&a.symbol).and_then(|m| m.last);
        if let Some(pool) = &self.pool {
            if let Err(e) = store::save_alert(pool, self.account.id(), &a).await {
                error!(error = %e, "terminal: alert not stored; refused");
                return no("storage unavailable".into());
            }
        }
        let id = a.id.clone();
        self.alerts.put(a);
        self.publish_alerts();
        self.alert_result(&id)
    }

    async fn add_alert(&mut self, id: String, symbol: String, rule: AlertRule, note: String, now: DateTime<Utc>) -> TmAlertResultDto {
        if self.alerts.get(&id).is_some() {
            return self.alert_result(&id);
        }
        if self.alerts.all().len() >= MAX_ALERTS {
            let reason = Some(format!("at most {MAX_ALERTS} alerts: delete one first"));
            return TmAlertResultDto { ok: false, reason, alert: None };
        }
        self.arm(Alert::new(id, symbol, rule, note, None, now), now).await
    }

    async fn arm_alert(&mut self, id: &str, now: DateTime<Utc>) -> TmAlertResultDto {
        let Some(old) = self.alerts.get(id).cloned() else {
            return TmAlertResultDto { ok: false, reason: Some("unknown alert".into()), alert: None };
        };
        let fresh = Alert { created_at: old.created_at, ..Alert::new(old.id, old.symbol, old.rule, old.note, None, now) };
        self.arm(fresh, now).await
    }

    async fn delete_alert(&mut self, id: &str) -> TmAlertResultDto {
        let no = |reason: &str| TmAlertResultDto { ok: false, reason: Some(reason.into()), alert: None };
        if self.alerts.get(id).is_none() {
            return no("unknown alert");
        }
        if let Some(pool) = &self.pool {
            if let Err(e) = store::delete_alert(pool, self.account.id(), id).await {
                error!(error = %e, "terminal: alert not deleted");
                return no("storage unavailable");
            }
        }
        self.alerts.remove(id);
        self.publish_alerts();
        TmAlertResultDto { ok: true, ..TmAlertResultDto::default() }
    }

    /// Once a second: a missing feed of an alert, the walls of the books, and the alerts that changed are stored.
    async fn tick_alerts(&mut self, now: DateTime<Utc>) {
        // After a restart. One at a time, and never more than half of the new feeds a minute: the rest is the owner's.
        let missing = self.alerts.symbols().into_iter().find(|s| !self.feeds.contains_key(*s) && self.instruments.contains_key(*s)).map(str::to_owned);
        if let Some(symbol) = missing {
            let recent = self.new_feeds.iter().filter(|t| **t > now - chrono::Duration::minutes(1)).count();
            if recent < (self.cfg.max_new_per_min / 2).max(1) {
                match self.watch(&symbol, now).await {
                    Ok(()) => self.publish_alerts(),
                    Err(WatchError::Limit(_)) => {} // the page shows that it is not watched
                    Err(WatchError::Other(e)) => warn!(symbol, error = %e, "terminal: no feed for an alert"),
                }
            }
        }
        let mut fired = false;
        for (symbol, h) in &self.depth {
            let want = self.alerts.walls_wanted(symbol);
            let seen = match h.shared.walls.lock() {
                Ok(g) if g.want == want => g.seen.clone(),
                Ok(mut g) => {
                    *g = book::WallBoard { want, seen: Vec::new() };
                    continue;
                }
                Err(_) => continue,
            };
            let Some(price) = self.market.get(symbol).and_then(|m| m.last) else { continue };
            for w in seen {
                fired |= self.alerts.on_walls(symbol, &w.cfg, &w.rows, price, w.ts, now);
            }
        }
        if fired {
            self.publish_alerts();
        }
        if self.alerts_wait.is_some_and(|t| now < t) {
            return;
        }
        self.alerts_wait = None;
        for a in self.alerts.unsaved() {
            if let Some(pool) = &self.pool {
                if let Err(e) = store::save_alert(pool, self.account.id(), &a).await {
                    warn!(error = %e, "terminal: alert not stored, again in {ALERT_RETRY_S} s");
                    self.alerts_wait = Some(now + chrono::Duration::seconds(ALERT_RETRY_S));
                    break;
                }
            }
            self.alerts.saved(&a.id);
        }
    }

    async fn cancel(&mut self, client_id: &str, now: DateTime<Utc>) -> TmOrderResultDto {
        if let Some(reason) = self.account.cancel_refusal(client_id) {
            return TmOrderResultDto { ok: false, reason: Some(reason), order: self.order_dto(client_id, None), ..TmOrderResultDto::default() };
        }
        let events = self.account.cancel(client_id, now);
        self.emit(&events).await;
        let r = self.result(&events, Some(client_id));
        if r.order.is_none() {
            return TmOrderResultDto { ok: false, reason: Some("unknown order".into()), ..r };
        }
        r
    }

    /// Moves the protecting stop of a position (TERM-01).
    async fn set_stop(&mut self, symbol: &str, price: Decimal, now: DateTime<Utc>) -> TmOrderResultDto {
        let Some(id) = self.id_of(symbol) else {
            return TmOrderResultDto { ok: false, reason: Some(format!("unknown symbol {symbol}")), ..TmOrderResultDto::default() };
        };
        match self.account.set_stop(&id, price, now) {
            Ok(events) => {
                self.emit(&events).await;
                // With latency the new stop has no event yet.
                self.persist(&[], now).await;
                self.publish_account();
                let stop = self.account.protection(&id).map(|s| s.req.client_id);
                self.result(&events, stop.as_deref())
            }
            Err(r) => TmOrderResultDto { ok: false, reason: Some(r.reason), ..TmOrderResultDto::default() },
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
        self.submit(req, None, now).await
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
                let tick = self.instruments.get(&symbol).map_or(Decimal::ZERO, |i| i.tick_size);
                if self.alerts.on_price(&symbol, t.price, tick, ev.ts_local) {
                    self.publish_alerts();
                }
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
        self.persist(&[], now).await;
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
        self.tick_alerts(now).await;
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
    use crate::platform::terminal::{RiskCfg, StopCfg};
    use rust_decimal_macros::dec;
    use shared_core::market::{BookSnapshot, InstrumentStatus, Kind, OrderKind, Tif, TradePrint};
    use shared_core::types::{Level, Side};
    use tokio::sync::oneshot;

    fn id(symbol: &str) -> InstrumentId {
        InstrumentId::new(VenueId::new("binance_usdm").unwrap(), symbol, Kind::Perp).unwrap()
    }

    fn btc() -> InstrumentId {
        id("BTCUSDT")
    }

    fn engine() -> (Engine, broadcast::Receiver<Arc<Vec<u8>>>) {
        engine_with(EngineCfg::default(), &["BTCUSDT"], None)
    }

    fn engine_with(cfg: EngineCfg, symbols: &[&str], source: Source) -> (Engine, broadcast::Receiver<Arc<Vec<u8>>>) {
        engine_of("t", cfg, symbols, source)
    }

    fn engine_of(account: &str, cfg: EngineCfg, symbols: &[&str], source: Source) -> (Engine, broadcast::Receiver<Arc<Vec<u8>>>) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
        let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
        let exec = PaperExecution::new(
            PaperConfig { order_latency: chrono::Duration::zero(), cancel_latency: chrono::Duration::zero(), retain_terminal: 100 },
            fees,
        );
        let account = Account::new(account.into(), dec!(10000), exec, RiskCfg::default(), Utc::now());
        let inst = |symbol: &&str| Instrument {
            id: id(symbol),
            base: symbol.trim_end_matches("USDT").into(),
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
        let insts = symbols.iter().map(inst).collect();
        let e = Engine::new(cfg, account, None, btc().venue, insts, source, EngineIo { out_tx, account_tx, md_tx });
        (e, out_rx)
    }

    fn md(payload: MdPayload) -> MdEvent {
        let now = Utc::now();
        MdEvent { instrument: btc(), ts_exchange: now, ts_local: now, payload }
    }

    async fn submit(e: &mut Engine, req: OrderRequest) -> TmOrderResultDto {
        submit_at(e, req, Utc::now()).await
    }

    async fn submit_at(e: &mut Engine, req: OrderRequest, now: DateTime<Utc>) -> TmOrderResultDto {
        let (tx, rx) = oneshot::channel();
        e.on_command(TmCommand::Submit { req, stop: None, reply: tx }, now).await;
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

    // --- S-04: limits of watched symbols ---

    const SYMBOLS: [&str; 5] = ["BTCUSDT", "ETHUSDT", "SOLUSDT", "XRPUSDT", "ADAUSDT"];

    /// `n` seconds after a fixed start.
    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_000_000 + secs, 0).unwrap()
    }

    fn limited(max_watched: usize, max_new_per_min: usize) -> Engine {
        engine_with(EngineCfg { max_watched, max_new_per_min, ..EngineCfg::default() }, &SYMBOLS, None).0
    }

    /// A watch through the command the API sends.
    async fn watch_cmd(e: &mut Engine, symbol: &str, now: DateTime<Utc>) -> Result<(), WatchError> {
        let (reply, rx) = oneshot::channel();
        e.on_command(TmCommand::Watch { symbol: symbol.into(), step: None, density: None, reply }, now).await;
        rx.await.unwrap()
    }

    fn limit_reason(r: Result<(), WatchError>) -> String {
        match r {
            Err(WatchError::Limit(reason)) => reason,
            other => panic!("expected a limit refusal, got {other:?}"),
        }
    }

    /// Places a buy limit order that rests below the market. The book comes
    /// first, as from an earlier watch: the gate wants a reference price.
    async fn rest_order(e: &mut Engine, symbol: &str, client_id: &str, now: DateTime<Utc>) -> TmOrderResultDto {
        let book = BookSnapshot { bids: vec![Level::new(dec!(1099), dec!(1))], asks: vec![Level::new(dec!(1100), dec!(1))], sequence: None };
        e.on_md(&MdEvent { instrument: id(symbol), ts_exchange: now, ts_local: now, payload: MdPayload::Book(book) }).await;
        let req = OrderRequest { instrument: id(symbol), ..req(client_id, Side::Buy, dec!(0.01), OrderKind::Limit { price: dec!(1000) }) };
        submit_at(e, req, now).await
    }

    fn watched(e: &Engine) -> Vec<String> {
        e.account_dto().watched
    }

    #[test]
    fn should_default_to_twenty_symbols() {
        assert_eq!(EngineCfg::default().max_watched, 20);
        assert_eq!(EngineCfg::default().max_new_per_min, 10);
    }

    #[tokio::test]
    async fn should_refuse_a_new_symbol_above_the_cap() {
        let mut e = limited(2, 100);
        assert_eq!(watch_cmd(&mut e, "BTCUSDT", at(0)).await, Ok(()));
        assert_eq!(watch_cmd(&mut e, "ETHUSDT", at(0)).await, Ok(()));
        let reason = limit_reason(watch_cmd(&mut e, "SOLUSDT", at(1)).await);
        assert!(reason.contains("limit 2"), "{reason}");
        assert_eq!(watched(&e), ["BTCUSDT", "ETHUSDT"], "nobody loses the feed, nothing is opened");
        assert_eq!(watch_cmd(&mut e, "ETHUSDT", at(2)).await, Ok(()), "a watched symbol is refreshed at the cap");
        assert_eq!(watch_cmd(&mut e, "NOPEUSDT", at(2)).await, Err(WatchError::Other("unknown symbol NOPEUSDT".into())));
    }

    #[tokio::test]
    async fn should_free_the_slot_of_an_idle_feed() {
        let mut e = limited(2, 100);
        watch_cmd(&mut e, "BTCUSDT", at(0)).await.unwrap();
        watch_cmd(&mut e, "ETHUSDT", at(0)).await.unwrap();
        watch_cmd(&mut e, "ETHUSDT", at(200)).await.unwrap();
        limit_reason(watch_cmd(&mut e, "SOLUSDT", at(300)).await);
        // BTC was last asked for 301 s ago, ETH 101 s ago; no timer tick in between
        assert_eq!(watch_cmd(&mut e, "SOLUSDT", at(301)).await, Ok(()));
        assert_eq!(watched(&e), ["ETHUSDT", "SOLUSDT"]);
    }

    #[tokio::test]
    async fn should_limit_new_watches_per_minute() {
        let mut e = limited(100, 2);
        watch_cmd(&mut e, "BTCUSDT", at(0)).await.unwrap();
        for s in 1..30 {
            watch_cmd(&mut e, "BTCUSDT", at(s)).await.expect("a watched symbol costs nothing");
        }
        watch_cmd(&mut e, "ETHUSDT", at(30)).await.unwrap();
        let reason = limit_reason(watch_cmd(&mut e, "SOLUSDT", at(31)).await);
        assert!(reason.contains("2 new symbols a minute") && reason.contains("29 s"), "{reason}");
        limit_reason(watch_cmd(&mut e, "SOLUSDT", at(59)).await);
        assert_eq!(watched(&e), ["BTCUSDT", "ETHUSDT"]);
        // the first watch leaves the window; refused attempts did not count
        assert_eq!(watch_cmd(&mut e, "SOLUSDT", at(60)).await, Ok(()));
        limit_reason(watch_cmd(&mut e, "XRPUSDT", at(61)).await);
        assert_eq!(watch_cmd(&mut e, "XRPUSDT", at(90)).await, Ok(()));
    }

    #[tokio::test]
    async fn should_open_the_feed_of_an_accepted_order_above_both_limits() {
        for (cap, rate) in [(1, 100), (100, 1)] {
            let mut e = limited(cap, rate);
            watch_cmd(&mut e, "BTCUSDT", at(0)).await.unwrap();
            limit_reason(watch_cmd(&mut e, "ETHUSDT", at(1)).await);
            assert!(rest_order(&mut e, "ETHUSDT", "eth", at(1)).await.ok);
            assert_eq!(watched(&e), ["BTCUSDT", "ETHUSDT"], "an order without a feed would never fill");
            assert_eq!(watch_cmd(&mut e, "ETHUSDT", at(2)).await, Ok(()));
            limit_reason(watch_cmd(&mut e, "SOLUSDT", at(2)).await);
        }
    }

    #[tokio::test]
    async fn should_not_open_a_feed_for_a_refused_order_above_the_cap() {
        let mut e = limited(1, 100);
        watch_cmd(&mut e, "BTCUSDT", at(0)).await.unwrap();
        let r = OrderRequest { instrument: id("ETHUSDT"), reduce_only: true, ..req("r", Side::Sell, dec!(1), OrderKind::Market) };
        assert!(!submit_at(&mut e, r, at(1)).await.ok);
        assert_eq!(watched(&e), ["BTCUSDT"]);
    }

    #[tokio::test]
    async fn should_keep_exposed_symbols_above_the_cap_until_they_are_flat() {
        let mut e = limited(1, 1);
        // the state after a restart: two positions and nothing watched yet
        for s in ["BTCUSDT", "ETHUSDT"] {
            let mut p = e.account().exec().position(&id(s));
            p.qty = dec!(0.01);
            p.avg_entry = dec!(1000);
            e.account.exec_mut().restore_position(p);
        }
        for s in ["BTCUSDT", "ETHUSDT"] {
            assert_eq!(watch_cmd(&mut e, s, at(0)).await, Ok(()), "{s}");
        }
        assert!(rest_order(&mut e, "SOLUSDT", "sol", at(0)).await.ok);
        e.on_second(at(3600), false).await;
        assert_eq!(watched(&e), ["BTCUSDT", "ETHUSDT", "SOLUSDT"], "exposure outlives the cap and the idle timer");
        limit_reason(watch_cmd(&mut e, "XRPUSDT", at(3600)).await);
        // the order is gone: the symbol is an ordinary idle one again
        let (reply, rx) = oneshot::channel();
        e.on_command(TmCommand::Cancel { client_id: "sol".into(), reply }, at(3601)).await;
        assert!(rx.await.unwrap().ok);
        e.on_second(at(3602), false).await;
        assert_eq!(watched(&e), ["BTCUSDT", "ETHUSDT"]);
    }

    #[tokio::test]
    async fn should_not_charge_exposed_symbols_to_the_rate_limit() {
        let mut e = limited(100, 1);
        for s in ["BTCUSDT", "ETHUSDT"] {
            assert!(rest_order(&mut e, s, s, at(0)).await.ok);
        }
        assert_eq!(watch_cmd(&mut e, "SOLUSDT", at(1)).await, Ok(()), "the owner still has the whole budget");
        limit_reason(watch_cmd(&mut e, "XRPUSDT", at(2)).await);
    }

    /// Counts subscriptions and refuses them all.
    struct DeadVenue(VenueId, std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl MarketData for DeadVenue {
        fn venue(&self) -> &VenueId {
            &self.0
        }
        fn supported_streams(&self) -> &[Stream] {
            &STREAMS
        }
        async fn instruments(&self) -> Result<Vec<Instrument>, shared_core::types::BotError> {
            Ok(Vec::new())
        }
        async fn server_time(&self) -> Result<DateTime<Utc>, shared_core::types::BotError> {
            Ok(Utc::now())
        }
        fn clock_offset_ms(&self) -> Option<i64> {
            None
        }
        async fn subscribe(&self, _: Subscription) -> Result<mpsc::Receiver<MdEvent>, shared_core::types::BotError> {
            self.1.fetch_add(1, Ordering::Relaxed);
            Err(shared_core::types::BotError::KillSwitchActivated)
        }
    }

    #[tokio::test]
    async fn should_charge_a_failed_subscription_to_the_rate_limit() {
        let venue = Arc::new(DeadVenue(btc().venue, std::sync::atomic::AtomicUsize::new(0)));
        let cfg = EngineCfg { max_new_per_min: 2, ..EngineCfg::default() };
        let (mut e, _rx) = engine_with(cfg, &SYMBOLS, Some(venue.clone()));
        for _ in 0..2 {
            assert!(matches!(watch_cmd(&mut e, "BTCUSDT", at(0)).await, Err(WatchError::Other(_))));
        }
        limit_reason(watch_cmd(&mut e, "BTCUSDT", at(1)).await);
        assert_eq!(venue.1.load(Ordering::Relaxed), 2, "the venue is not asked again");
        assert!(watched(&e).is_empty());
    }

    // --- TERM-01: mandatory stops ---

    /// The engine as the binary runs it, with 1 % default stops and a book.
    async fn guarded() -> Engine {
        let (mut e, _rx) = engine();
        e.account = e.account.with_stops(StopCfg { default_major_pct: dec!(0.01), ..StopCfg::default() });
        quote(&mut e, dec!(1000)).await;
        e
    }

    async fn quote(e: &mut Engine, bid: Decimal) {
        let (bids, asks) = (vec![Level::new(bid, dec!(5))], vec![Level::new(bid + dec!(0.1), dec!(5))]);
        e.on_md(&md(MdPayload::Book(BookSnapshot { bids, asks, sequence: None }))).await;
    }

    async fn submit_stop(e: &mut Engine, req: OrderRequest, stop: Decimal) -> TmOrderResultDto {
        let (reply, rx) = oneshot::channel();
        e.on_command(TmCommand::Submit { req, stop: Some(stop), reply }, Utc::now()).await;
        rx.await.unwrap()
    }

    async fn set_stop(e: &mut Engine, price: Decimal) -> TmOrderResultDto {
        let (reply, rx) = oneshot::channel();
        e.on_command(TmCommand::SetStop { symbol: "BTCUSDT".into(), price, reply }, Utc::now()).await;
        rx.await.unwrap()
    }

    async fn cancel(e: &mut Engine, client_id: &str) -> TmOrderResultDto {
        let (reply, rx) = oneshot::channel();
        e.on_command(TmCommand::Cancel { client_id: client_id.into(), reply }, Utc::now()).await;
        rx.await.unwrap()
    }

    fn protective(e: &Engine) -> TmOrderDto {
        e.account_dto().open_orders.into_iter().find(|o| o.protective).expect("a protecting stop")
    }

    #[tokio::test]
    async fn should_show_the_stop_and_say_why_it_cannot_be_cancelled() {
        let mut e = guarded().await;
        assert!(submit(&mut e, req("long", Side::Buy, dec!(1), OrderKind::Market)).await.ok);
        let bid = submit_stop(&mut e, req("bid", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(995) }), dec!(980)).await;
        assert_eq!(bid.order.unwrap().stop, Some(980.0));
        let dto = e.account_dto();
        assert_eq!((dto.positions[0].stop, &dto.positions[0].stop_note), (Some(990.0), &None));
        let bid = dto.open_orders.iter().find(|o| o.client_id == "bid").unwrap();
        assert_eq!((bid.protective, bid.stop), (false, Some(980.0)));
        let id = protective(&e).client_id;

        let r = cancel(&mut e, &id).await;
        assert!(!r.ok && r.reason.unwrap().contains("cannot be cancelled"));
        let (reply, rx) = oneshot::channel();
        e.on_command(TmCommand::CancelAll { symbol: None, reply }, Utc::now()).await;
        assert!(rx.await.unwrap().ok);
        assert_eq!(e.account_dto().open_orders.len(), 1);
        assert_eq!(protective(&e).client_id, id);

        let r = set_stop(&mut e, dec!(1200)).await;
        assert!(!r.ok && r.reason.unwrap().contains("wrong side"));
        let r = set_stop(&mut e, dec!(970)).await;
        assert!(r.ok && r.order.unwrap().trigger == Some(970.0));
        assert_eq!(e.account_dto().positions[0].stop, Some(970.0));
        let r = submit_stop(&mut e, req("bad", Side::Buy, dec!(1), OrderKind::Market), dec!(1200)).await;
        assert!(!r.ok && r.reason.unwrap().contains("wrong side"));
        assert_eq!(e.account().exec().position(&btc()).qty, dec!(1), "nothing was sent");
    }

    async fn scratch_pool() -> PgPool {
        let pool = PgPool::connect(&std::env::var("TM_TEST_DATABASE_URL").expect("TM_TEST_DATABASE_URL")).await.unwrap();
        store::test_schema(&pool).await;
        pool
    }

    /// A new process on the same database.
    async fn restarted(pool: &PgPool, account: &str) -> Engine {
        let (mut e, _rx) = engine_of(account, EngineCfg::default(), &["BTCUSDT"], None);
        e.account = e.account.with_stops(StopCfg { default_major_pct: dec!(0.01), ..StopCfg::default() });
        e.pool = Some(pool.clone());
        e.restore(Utc::now()).await.unwrap();
        e
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn should_have_the_stops_again_after_a_restart() {
        let pool = scratch_pool().await;
        let acct = format!("test-{}", uuid::Uuid::new_v4());
        let mut e = restarted(&pool, &acct).await;
        quote(&mut e, dec!(1000)).await;
        submit_stop(&mut e, req("bid", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(995) }), dec!(980)).await;
        assert!(submit(&mut e, req("long", Side::Buy, dec!(1), OrderKind::Market)).await.ok);
        set_stop(&mut e, dec!(985)).await;
        submit(&mut e, req("add", Side::Buy, dec!(0.5), OrderKind::Market)).await;

        let mut b = restarted(&pool, &acct).await;
        let stop = protective(&b);
        assert_eq!((stop.trigger, stop.qty, stop.side.as_str()), (Some(985.0), 1.5, "SELL"));
        let open = b.account_dto().open_orders;
        assert_eq!(open.len(), 2, "the replaced stop is gone: {open:?}");
        assert_eq!(open.iter().find(|o| o.client_id == "bid").unwrap().stop, Some(980.0));
        // The stop fires; its fill and its end are stored.
        assert!(cancel(&mut b, "bid").await.ok);
        quote(&mut b, dec!(984)).await;
        b.on_md(&md(MdPayload::Trade(TradePrint { price: dec!(984.9), qty: dec!(0.001), aggressor: Side::Sell, trade_id: "1".into() }))).await;
        let c = restarted(&pool, &acct).await;
        assert!(c.account_dto().open_orders.is_empty() && c.account_dto().positions.is_empty(), "a stop fires once");
        let row = store::get_order(&pool, &acct, &stop.client_id).await.unwrap().unwrap();
        assert_eq!((row.view.status, row.view.filled_qty), (OrderStatus::Filled, dec!(1.5)));
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn should_have_stop_limits_again_in_the_same_state_after_a_restart() {
        let pool = scratch_pool().await;
        let acct = format!("test-{}", uuid::Uuid::new_v4());
        let print = |price| md(MdPayload::Trade(TradePrint { price, qty: dec!(1), aggressor: Side::Buy, trade_id: "1".into() }));
        let show = |e: &Engine| {
            let mut all: Vec<_> = e.account_dto().open_orders.into_iter().map(|o| (o.client_id, o.kind, o.trigger, o.price, o.triggered, o.stop)).collect();
            all.sort_by(|a, b| a.0.cmp(&b.0));
            all
        };
        let mut e = restarted(&pool, &acct).await;
        quote(&mut e, dec!(1000)).await;
        // Both wait; the first is triggered at 1005 and rests below the market.
        for (id, trigger, price) in [("fired", dec!(1005), dec!(995)), ("waits", dec!(1010), dec!(1011))] {
            assert!(submit_stop(&mut e, req(id, Side::Buy, dec!(1), OrderKind::StopLimit { trigger, price }), dec!(980)).await.ok);
        }
        e.on_md(&print(dec!(1005))).await;
        let before = show(&e);
        assert_eq!(before.iter().map(|o| (o.0.as_str(), o.4)).collect::<Vec<_>>(), [("fired", true), ("waits", false)]);

        let mut b = restarted(&pool, &acct).await;
        assert_eq!(show(&b), before);
        let stored = store::recent_orders(&pool, &acct, 10).await.unwrap();
        assert_eq!(stored.iter().map(|o| (o.view.triggered, o.stop)).collect::<Vec<_>>().len(), 2);
        assert!(stored.iter().all(|o| o.stop == Some(dec!(980)) && o.view.triggered == (o.view.req.client_id == "fired")), "{stored:?}");
        // A print through 995 fills the limit order only.
        quote(&mut b, dec!(994)).await;
        b.on_md(&print(dec!(994.5))).await;
        quote(&mut b, dec!(1010)).await;
        assert!(b.account_dto().open_orders.iter().any(|o| o.client_id == "waits" && !o.triggered));
        b.on_md(&print(dec!(1010))).await;
        let c = restarted(&pool, &acct).await;
        let left = show(&c);
        assert!(left.iter().all(|o| o.1 == "stop_market"), "only the protecting stop: {left:?}");
        let row = store::get_order(&pool, &acct, "waits").await.unwrap().unwrap();
        assert_eq!((row.view.status, row.view.triggered), (OrderStatus::Filled, true));
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn should_alert_about_a_stored_position_without_a_stop() {
        let pool = scratch_pool().await;
        let acct = format!("test-{}", uuid::Uuid::new_v4());
        let mut e = restarted(&pool, &acct).await;
        quote(&mut e, dec!(1000)).await;
        submit(&mut e, req("long", Side::Buy, dec!(1), OrderKind::Market)).await;
        // As a version without the rule left it.
        sqlx::query("DELETE FROM tm_orders WHERE account = $1 AND client_id LIKE 'tmstop-%'").bind(&acct).execute(&pool).await.unwrap();
        let mut b = restarted(&pool, &acct).await;
        let p = b.account_dto().positions.remove(0);
        assert!(p.stop.is_none() && p.stop_note.unwrap().contains("without a stop"));
        quote(&mut b, dec!(1000)).await;
        let p = b.account_dto().positions.remove(0);
        assert!(p.stop == Some(990.0) && p.stop_note.unwrap().contains("default stop set"));
        let alerts: i64 = sqlx::query_scalar("SELECT count(*) FROM tm_events WHERE account = $1 AND kind = 'stop_alert'")
            .bind(&acct)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(alerts, 2);
        assert_eq!(protective(&restarted(&pool, &acct).await).trigger, Some(990.0), "stored");
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn should_store_a_stop_later_when_the_write_failed() {
        let pool = scratch_pool().await;
        let acct = format!("test-{}", uuid::Uuid::new_v4());
        let mut e = restarted(&pool, &acct).await;
        quote(&mut e, dec!(1000)).await;
        submit(&mut e, req("long", Side::Buy, dec!(1), OrderKind::Market)).await;
        let dead = PgPool::connect(&std::env::var("TM_TEST_DATABASE_URL").unwrap()).await.unwrap();
        dead.close().await;
        e.pool = Some(dead);
        assert!(set_stop(&mut e, dec!(985)).await.ok);
        e.pool = Some(pool.clone());
        e.on_second(Utc::now(), false).await;
        let b = restarted(&pool, &acct).await;
        assert_eq!(protective(&b).trigger, Some(985.0));
        assert_eq!(b.account_dto().open_orders.len(), 1);
    }

    // --- TERM-04: alerts ---

    async fn alert_cmd(e: &mut Engine, now: DateTime<Utc>, make: impl FnOnce(oneshot::Sender<TmAlertResultDto>) -> TmCommand) -> TmAlertResultDto {
        let (reply, rx) = oneshot::channel();
        e.on_command(make(reply), now).await;
        rx.await.unwrap()
    }

    async fn add_alert(e: &mut Engine, id: &str, symbol: &str, rule: AlertRule, now: DateTime<Utc>) -> TmAlertResultDto {
        alert_cmd(e, now, |reply| TmCommand::AddAlert { id: id.into(), symbol: symbol.into(), rule, note: "n".into(), reply }).await
    }

    async fn arm_alert(e: &mut Engine, id: &str, now: DateTime<Utc>) -> TmAlertResultDto {
        alert_cmd(e, now, |reply| TmCommand::ArmAlert { id: id.into(), reply }).await
    }

    async fn delete_alert(e: &mut Engine, id: &str, now: DateTime<Utc>) -> TmAlertResultDto {
        alert_cmd(e, now, |reply| TmCommand::DeleteAlert { id: id.into(), reply }).await
    }

    fn at_price(price: Decimal) -> AlertRule {
        AlertRule::Price { price }
    }

    async fn trade(e: &mut Engine, symbol: &str, price: Decimal, now: DateTime<Utc>) {
        let payload = MdPayload::Trade(TradePrint { price, qty: dec!(1), aggressor: Side::Buy, trade_id: "1".into() });
        e.on_md(&MdEvent { instrument: id(symbol), ts_exchange: now, ts_local: now, payload }).await;
    }

    /// Ids of the alerts that are off, in every `tm_alerts` frame so far.
    fn fired_frames(rx: &mut broadcast::Receiver<Arc<Vec<u8>>>) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        while let Ok(b) = rx.try_recv() {
            let v: serde_json::Value = rmp_serde::from_slice(&b).unwrap();
            if v["type"] == "tm_alerts" {
                let list = v["data"].as_array().unwrap().iter().filter(|a| a["armed"] == false);
                out.push(list.map(|a| a["id"].as_str().unwrap().to_owned()).collect());
            }
        }
        out
    }

    #[tokio::test]
    async fn should_fire_an_alert_once_and_again_only_after_it_was_armed() {
        let (mut e, mut rx) = engine_with(EngineCfg::default(), &SYMBOLS, None);
        watch_cmd(&mut e, "BTCUSDT", at(0)).await.unwrap();
        trade(&mut e, "BTCUSDT", dec!(1000), at(0)).await;
        let r = add_alert(&mut e, "a", "BTCUSDT", at_price(dec!(1010)), at(1)).await;
        assert!(r.ok && r.alert.as_ref().is_some_and(|a| a.armed && a.watched && a.note == "n"), "{r:?}");
        fired_frames(&mut rx);
        trade(&mut e, "BTCUSDT", dec!(1000), at(2)).await;
        assert!(fired_frames(&mut rx).is_empty(), "nothing on arming");
        trade(&mut e, "BTCUSDT", dec!(1011), at(3)).await;
        assert_eq!(fired_frames(&mut rx), [["a"]], "told at once");
        trade(&mut e, "BTCUSDT", dec!(1000), at(4)).await;
        trade(&mut e, "BTCUSDT", dec!(1011), at(5)).await;
        assert!(fired_frames(&mut rx).is_empty());
        let a = arm_alert(&mut e, "a", at(6)).await.alert.unwrap();
        assert!(a.armed && a.fired_at.is_none() && a.armed_at == ms(at(6)) && a.created == ms(at(1)));
        trade(&mut e, "BTCUSDT", dec!(1012), at(7)).await;
        assert!(e.alert_dtos()[0].armed, "armed above the price");
        trade(&mut e, "BTCUSDT", dec!(1009), at(8)).await;
        let a = &e.alert_dtos()[0];
        assert_eq!((a.armed, a.fired_at, a.fired_price), (false, Some(ms(at(8))), Some(1009.0)));
        assert!(e.account().exec().open_orders().is_empty(), "an alert never sends an order");
        assert!(delete_alert(&mut e, "a", at(9)).await.ok && e.alert_dtos().is_empty());
        assert!(!delete_alert(&mut e, "a", at(9)).await.ok && !arm_alert(&mut e, "a", at(9)).await.ok);
    }

    #[tokio::test]
    async fn should_keep_the_feed_of_an_armed_alert_within_the_limits() {
        let mut e = limited(2, 100);
        assert!(add_alert(&mut e, "a", "BTCUSDT", at_price(dec!(1)), at(0)).await.ok);
        assert!(add_alert(&mut e, "b", "ETHUSDT", at_price(dec!(1)), at(0)).await.ok);
        e.on_second(at(3600), false).await;
        assert_eq!(watched(&e), ["BTCUSDT", "ETHUSDT"]);
        let r = add_alert(&mut e, "c", "SOLUSDT", at_price(dec!(1)), at(3600)).await;
        let reason = r.reason.unwrap();
        assert!(!r.ok && reason.contains("SOLUSDT cannot be watched") && reason.contains("limit 2") && reason.contains("2 of them have an armed alert"), "{reason}");
        assert_eq!(e.alert_dtos().len(), 2, "nothing is kept that cannot fire");
        assert!(!add_alert(&mut e, "x", "NOPEUSDT", at_price(dec!(1)), at(3600)).await.ok);
        // Fired or deleted: the slot is an ordinary idle one.
        trade(&mut e, "BTCUSDT", dec!(2), at(3601)).await;
        trade(&mut e, "BTCUSDT", dec!(1), at(3602)).await;
        assert!(add_alert(&mut e, "c", "SOLUSDT", at_price(dec!(1)), at(3603)).await.ok);
        assert_eq!(watched(&e), ["ETHUSDT", "SOLUSDT"]);
        limit_reason(watch_cmd(&mut e, "BTCUSDT", at(3604)).await);
        let r = arm_alert(&mut e, "a", at(3604)).await;
        assert!(!r.ok && !e.alert_dtos()[0].armed, "arming needs the feed too");
        delete_alert(&mut e, "b", at(3605)).await;
        assert!(arm_alert(&mut e, "a", at(3606)).await.ok);
    }

    #[tokio::test]
    async fn should_cap_the_number_of_alerts_and_not_repeat_one() {
        let (mut e, _rx) = engine();
        for i in 0..MAX_ALERTS {
            assert!(add_alert(&mut e, &format!("a{i}"), "BTCUSDT", at_price(dec!(1)), at(0)).await.ok);
        }
        assert!(add_alert(&mut e, "a0", "BTCUSDT", at_price(dec!(5)), at(1)).await.ok, "a repeated request");
        assert_eq!(e.alert_dtos()[0].price, Some(1.0));
        let r = add_alert(&mut e, "one", "BTCUSDT", at_price(dec!(1)), at(1)).await;
        assert!(!r.ok && r.reason.unwrap().contains("at most 50 alerts"));
        assert_eq!(e.alert_dtos().len(), MAX_ALERTS);
        delete_alert(&mut e, "a7", at(2)).await;
        assert!(add_alert(&mut e, "one", "BTCUSDT", at_price(dec!(1)), at(2)).await.ok);
    }

    #[tokio::test]
    async fn should_open_the_feeds_of_restored_alerts_step_by_step() {
        let mut e = limited(4, 4);
        let restored = |s: &&str| Alert::new((*s).into(), (*s).into(), at_price(dec!(1)), String::new(), None, at(0));
        e.alerts = Alerts::restored(SYMBOLS.iter().map(restored).collect());
        assert!(e.alert_dtos().iter().all(|a| !a.watched));
        for s in 0..5 {
            e.on_second(at(s), false).await;
        }
        assert_eq!(watched(&e).len(), 2, "half of the rate");
        assert_eq!(watch_cmd(&mut e, "XRPUSDT", at(5)).await, Ok(()), "the owner still gets one");
        for s in 60..300 {
            e.on_second(at(s), false).await;
        }
        assert_eq!(watched(&e).len(), 4, "the cap counts for alerts");
        assert_eq!(e.alert_dtos().iter().filter(|a| !a.watched).count(), 1, "and the page can say so");
    }

    #[tokio::test]
    async fn should_fire_a_density_alert_from_the_book_of_the_symbol() {
        let (mut e, mut rx) = engine();
        watch_cmd(&mut e, "BTCUSDT", at(0)).await.unwrap();
        let shared = book::BookShared::default();
        let (prints, _prx) = mpsc::channel(8);
        e.depth.insert("BTCUSDT".into(), book::DepthHandle { shared: shared.clone(), prints, tasks: Vec::new() });
        trade(&mut e, "BTCUSDT", dec!(1000), at(0)).await;
        let rule = AlertRule::Density { within_pct: dec!(1), huge_only: false, secs: 3, step: 5, mode: "manual".into(), big: dec!(10), huge: dec!(50) };
        assert!(add_alert(&mut e, "d", "BTCUSDT", rule, at(0)).await.ok);
        e.on_second(at(1), false).await;
        let want = shared.walls.lock().unwrap().want.clone();
        assert_eq!(want, [book::WallCfg { step: 5, mode: book::density_mode("manual", dec!(10), dec!(50)) }]);
        fired_frames(&mut rx);
        for s in 2..10 {
            let wall = crate::platform::indicators::density::Density { price: dec!(995), size: dec!(12), bid: true, huge: false, since: 0, touches: 0 };
            let rows = if s >= 4 { vec![wall] } else { Vec::new() };
            shared.walls.lock().unwrap().seen = vec![book::Walls { cfg: want[0], ts: ms(at(s)), rows }];
            e.on_second(at(s), false).await;
            assert_eq!(e.alert_dtos()[0].armed, s < 7, "{s}");
        }
        assert_eq!(fired_frames(&mut rx), [["d"]]);
        assert!(shared.walls.lock().unwrap().want.is_empty(), "nobody asks any more");
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn should_have_the_alerts_again_after_a_restart() {
        let pool = scratch_pool().await;
        let acct = format!("test-{}", uuid::Uuid::new_v4());
        let mut e = restarted(&pool, &acct).await;
        let t0 = Utc::now();
        // `late` is armed before there is a price: the first trade is what it compares with.
        assert!(add_alert(&mut e, "late", "BTCUSDT", at_price(dec!(1010)), t0).await.ok);
        trade(&mut e, "BTCUSDT", dec!(1000), t0).await;
        let near = AlertRule::Level { price: dec!(950), near: dashboard_api::terminal::Near::Pct(dec!(1)) };
        for (id, rule) in [("up", at_price(dec!(1020))), ("down", near), ("done", at_price(dec!(1001))), ("gone", at_price(dec!(1)))] {
            assert!(add_alert(&mut e, id, "BTCUSDT", rule, t0).await.ok);
        }
        trade(&mut e, "BTCUSDT", dec!(1002), t0).await;
        assert!(delete_alert(&mut e, "gone", t0).await.ok);
        e.on_second(t0, false).await;
        let before = e.alert_dtos();
        assert_eq!(before.iter().filter(|a| !a.armed).map(|a| a.id.as_str()).collect::<Vec<_>>(), ["done"]);

        // Same side as before: silence. Then the process is down while the price falls to 955.
        let mut b = restarted(&pool, &acct).await;
        b.on_second(Utc::now(), false).await;
        // All were made at the same moment, so the database orders them by id.
        let strip = |mut v: Vec<TmAlertDto>| -> Vec<_> {
            v.sort_by(|a, b| a.id.cmp(&b.id));
            v.into_iter().map(|a| TmAlertDto { created: 0, armed_at: 0, fired_at: a.fired_at.map(|_| 0), ..a }).collect()
        };
        assert_eq!(strip(b.alert_dtos()), strip(before));
        trade(&mut b, "BTCUSDT", dec!(1005), Utc::now()).await;
        assert_eq!(b.alert_dtos().iter().filter(|a| a.armed).count(), 3);

        let mut c = restarted(&pool, &acct).await;
        trade(&mut c, "BTCUSDT", dec!(955), Utc::now()).await;
        let down = c.alert_dtos().into_iter().find(|a| a.id == "down").unwrap();
        assert!(!down.armed && down.while_down && down.text.unwrap().contains("while the terminal was down"));
        trade(&mut c, "BTCUSDT", dec!(1010), Utc::now()).await;
        let late = c.alert_dtos().into_iter().find(|a| a.id == "late").unwrap();
        assert!(!late.armed && !late.while_down, "that crossing was seen");
        c.on_second(Utc::now(), false).await;

        let mut d = restarted(&pool, &acct).await;
        trade(&mut d, "BTCUSDT", dec!(1015), Utc::now()).await;
        assert_eq!(d.alert_dtos().iter().filter(|a| a.armed).map(|a| a.id.as_str()).collect::<Vec<_>>(), ["up"], "a fired one stays off");
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn should_refuse_an_alert_that_cannot_be_stored_and_store_a_fired_one_later() {
        let pool = scratch_pool().await;
        let acct = format!("test-{}", uuid::Uuid::new_v4());
        let mut e = restarted(&pool, &acct).await;
        trade(&mut e, "BTCUSDT", dec!(1000), Utc::now()).await;
        assert!(add_alert(&mut e, "a", "BTCUSDT", at_price(dec!(1010)), Utc::now()).await.ok);
        let dead = PgPool::connect(&std::env::var("TM_TEST_DATABASE_URL").unwrap()).await.unwrap();
        dead.close().await;
        e.pool = Some(dead);
        let r = add_alert(&mut e, "b", "BTCUSDT", at_price(dec!(1)), Utc::now()).await;
        assert!(!r.ok && r.reason.as_deref() == Some("storage unavailable"));
        assert!(!delete_alert(&mut e, "a", Utc::now()).await.ok);
        let t0 = Utc::now();
        let later = |s: i64| t0 + chrono::Duration::seconds(s);
        trade(&mut e, "BTCUSDT", dec!(1010), t0).await;
        e.on_second(t0, false).await;
        // Every try may hold the engine for the whole acquire timeout: the next one waits 10 s.
        e.pool = Some(pool.clone());
        e.on_second(later(9), false).await;
        let list = restarted(&pool, &acct).await.alert_dtos();
        assert!(list[0].armed, "too early: {list:?}");
        e.on_second(later(10), false).await;
        let list = restarted(&pool, &acct).await.alert_dtos();
        assert!(list.len() == 1 && !list[0].armed, "{list:?}");
    }

    /// R-04: a slow day-stats read must not stop the engine loop.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn a_slow_day_stats_read_does_not_hold_the_engine() {
        let url = std::env::var("TM_TEST_DATABASE_URL").expect("TM_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        store::test_schema(&pool).await;
        let (mut e, _rx) = engine();
        e.pool = Some(pool.clone());
        // another session holds tm_fills: the read waits until it ends
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE tm_fills IN ACCESS EXCLUSIVE MODE").execute(&mut *blocker).await.unwrap();
        let (tx, rx) = oneshot::channel();
        let handled = tokio::time::timeout(Duration::from_secs(2), e.on_command(TmCommand::DayStats { reply: tx }, Utc::now())).await;
        assert!(handled.is_ok(), "on_command waited for the database");
        // meanwhile the engine still takes other commands
        let (ctx, crx) = oneshot::channel();
        let r = tokio::time::timeout(Duration::from_secs(2), e.on_command(TmCommand::Cancel { client_id: "none".into(), reply: ctx }, Utc::now())).await;
        assert!(r.is_ok(), "engine stopped while the read waited");
        drop(crx);
        blocker.rollback().await.unwrap();
        let dto = tokio::time::timeout(Duration::from_secs(10), rx).await.expect("reply after the lock ends").unwrap();
        assert_eq!(dto.trades, 0);
    }
}
