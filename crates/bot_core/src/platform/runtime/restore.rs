//! Restore and reconciliation on start (F3-11, BLUEPRINT "Host restart
//! mid-run").
//!
//! Order of a start: [`Warmup`] over recorded history, then [`begin`]: load,
//! compare the account with its fills, load the last [`Saved`] state into the
//! strategy, take a new generation, close the orders that did not survive. Only
//! the core it returns may trade.
//!
//! - The warmup has an account of its own. History must not fill restored
//!   orders, book funding a second time or move the risk day.
//! - Positions that do not equal the stored fills are never repaired: the
//!   instance is killed (which alerts once) and nothing else is written.
//! - An order that was never acknowledged never reached the venue, so it is
//!   closed and not sent again: the risk gate may have refused it.
//! - Resting orders survive only a break shorter than `stale_ms`, like a break
//!   of the feed. After a longer one nobody knows whether they were filled.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{
    ExecEvent, ExecKind, Execution, InstrumentId, MdEvent, MdPayload, OrderStatus, OrderView, Position, Subscription, TradePrint,
};
use shared_core::types::Side;
use sqlx::{PgPool, Row};
use tracing::{error, info, warn};

use super::config::InstanceCfg;
use super::core::{Input, InputKind, InstanceCore, State};
use super::ctx::Ctx;
use super::event::Event;
use super::health::FundingWatch;
use super::kill::Desk;
use super::params::FieldError;
use super::replay::{StaleWatch, TICK_MS};
use super::source_pf::{PfSource, Timed};
use super::store::{self, EventRow, Snapshot};
use super::strategy::{Strategy, StrategyMeta};
use crate::platform::account::{Account, RiskDay};
use crate::platform::terminal::store as tm;

/// Quote units; far below anything an account can notice.
const TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 6);

// ---------------------------------------------------------------- saved state

/// What a restart needs besides the `tm_*` tables; `st_snapshots.data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub strategy: String,
    pub version: u32,
    /// [`Strategy::snapshot`]; `None` if there never was one.
    pub state: Option<Value>,
    pub deposit: Decimal,
    pub equity: Decimal,
    /// Equity the drawdown limit is measured from.
    pub peak_equity: Decimal,
    /// The drawdown limit had killed the account.
    pub drawdown_kill: bool,
    /// Last reference price per instrument. Without it a position would be worth
    /// its entry price until the first quote, and that false profit or loss could
    /// trip a limit.
    pub marks: BTreeMap<String, Decimal>,
}

impl Saved {
    #[must_use]
    pub fn new(cfg: &InstanceCfg, version: u32, state: Option<Value>, account: &Account) -> Self {
        let mark = |id: &InstrumentId| Some((id.to_string(), account.exec().reference_price(id)?));
        Self {
            strategy: cfg.strategy.clone(),
            version,
            state,
            deposit: cfg.deposit,
            equity: account.equity(),
            peak_equity: account.peak_equity(),
            drawdown_kill: account.drawdown_kill().is_some(),
            marks: cfg.instruments.iter().filter_map(mark).collect(),
        }
    }
}

/// Everything a restored core starts with. It goes into the event log of the
/// start: a capture of a restored run can only be replayed from here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartState {
    pub positions: Vec<Position>,
    /// Resting orders that survive, with their client ids.
    pub open_orders: Vec<OrderView>,
    pub marks: BTreeMap<String, Decimal>,
    /// Today's row; `None` = a new day.
    pub day: Option<RiskDay>,
    /// Last known equity; what a new day starts from.
    pub equity: Option<Decimal>,
    pub peak_equity: Option<Decimal>,
    pub state: Option<Value>,
}

impl StartState {
    /// Puts the state into a fresh account and its strategy.
    ///
    /// # Errors
    /// The strategy refuses its snapshot.
    pub fn apply(&self, account: &mut Account, strategy: &mut dyn Strategy, now: DateTime<Utc>) -> Result<(), String> {
        let exec = account.exec_mut();
        for p in &self.positions {
            exec.restore_position(p.clone());
            let Some(price) = self.marks.get(&p.instrument.to_string()).copied() else { continue };
            // As a trade: the first quote replaces it. A mark would stay.
            let print = TradePrint { price, qty: Decimal::ZERO, aggressor: Side::Buy, trade_id: "restore".into() };
            exec.on_market(&MdEvent {
                instrument: p.instrument.clone(),
                ts_exchange: now,
                ts_local: now,
                payload: MdPayload::Trade(print),
            });
        }
        for o in &self.open_orders {
            exec.restore_order(o.clone(), now);
        }
        let equity = self.equity.unwrap_or_else(|| account.equity());
        account.restore_day(self.day.clone().unwrap_or(RiskDay { day: now.date_naive(), start_equity: equity, lock: None }));
        account.restore_peak(self.peak_equity.unwrap_or(equity));
        let Some(state) = &self.state else { return Ok(()) };
        catch_unwind(AssertUnwindSafe(|| strategy.restore(state)))
            .unwrap_or_else(|_| Err("panic".into()))
            .map_err(|e| format!("the strategy does not take its snapshot: {e}"))
    }
}

// ---------------------------------------------------------------- stored state

/// Totals of the fills of one instrument.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FillSum {
    qty: Decimal,
    fees: Decimal,
    /// Sold minus bought: price times venue units.
    cash: Decimal,
}

/// The last run as the database knows it.
#[derive(Debug, Default)]
struct Found {
    account: tm::Restored,
    /// By instrument, as stored.
    fills: BTreeMap<String, FillSum>,
    /// Filled quantity of the open orders, by client id.
    filled: BTreeMap<String, Decimal>,
    snapshot: Option<Snapshot>,
}

/// Orders to close: view, reason.
type Closed = Vec<(OrderView, String)>;

impl Found {
    async fn load(pool: &PgPool, instance: &str, now: DateTime<Utc>) -> Result<Self, sqlx::Error> {
        let account = store::account_id(instance);
        let restored = tm::load(pool, &account, now.date_naive()).await?;
        // Until F3-11 a start emptied the positions and kept the fills; its
        // generation is where the account begins.
        let since: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(generation), 0) FROM st_events WHERE instance = $1 AND kind = 'reset'")
            .bind(instance)
            .fetch_one(pool)
            .await?;
        let rows = sqlx::query(
            "SELECT instrument, SUM(CASE side WHEN 'BUY' THEN qty ELSE -qty END) AS qty, ROUND(SUM(fee), 12) AS fees, \
             ROUND(SUM(CASE side WHEN 'BUY' THEN -qty * price ELSE qty * price END), 12) AS cash FROM tm_fills \
             WHERE account = $1 AND ($2 = 0 OR substring(client_id from '-([0-9]+)-[0-9]+$')::bigint >= $2) GROUP BY instrument",
        )
        .bind(&account)
        .bind(since)
        .fetch_all(pool)
        .await?;
        let mut fills = BTreeMap::new();
        for r in rows {
            let sum = FillSum { qty: r.try_get("qty")?, fees: r.try_get("fees")?, cash: r.try_get("cash")? };
            fills.insert(r.try_get("instrument")?, sum);
        }
        let open: Vec<String> = restored.open_orders.iter().map(|o| o.req.client_id.clone()).collect();
        let filled = sqlx::query_as("SELECT client_id, SUM(qty) FROM tm_fills WHERE account = $1 AND client_id = ANY($2) GROUP BY client_id")
            .bind(&account)
            .bind(&open)
            .fetch_all(pool)
            .await?;
        let snapshot = store::load_snapshot(pool, instance).await?;
        Ok(Self { account: restored, fills, filled: filled.into_iter().collect(), snapshot })
    }

    /// Positions and open orders must be exactly what the fills say.
    fn reconcile(&self) -> Result<(), String> {
        let stored: BTreeMap<String, &Position> = self.account.positions.iter().map(|p| (p.instrument.to_string(), p)).collect();
        let ids: BTreeSet<&String> = stored.keys().chain(self.fills.keys()).collect();
        for id in ids {
            let sum = self.fills.get(id).cloned().unwrap_or_default();
            let p = stored.get(id);
            let of = |f: fn(&Position) -> Decimal| p.map_or(Decimal::ZERO, |p| f(p));
            let (qty, entry, size) = (of(|p| p.qty), of(|p| p.avg_entry), p.map_or(Decimal::ONE, |p| p.contract_size));
            // Money in and out plus the cost of what is still open.
            let realized = (sum.cash + qty * entry) * size;
            let money = [("fees", of(|p| p.fees), sum.fees), ("realized", of(|p| p.realized), realized)];
            let wrong = std::iter::once(("position", qty, sum.qty))
                .filter(|(_, a, b)| a != b)
                .chain(money.into_iter().filter(|(_, a, b)| (a - b).abs() > TOLERANCE))
                .next();
            if let Some((what, stored, fills)) = wrong {
                return Err(format!("{what} of {id} is {stored}, its fills say {fills}"));
            }
        }
        for o in &self.account.open_orders {
            let fills = self.filled.get(&o.req.client_id).copied().unwrap_or_default();
            if o.filled_qty != fills {
                return Err(format!("order {} is filled {}, its fills say {fills}", o.req.client_id, o.filled_qty));
            }
        }
        Ok(())
    }

    /// Last moment the instance was known to run.
    fn alive(&self) -> Option<DateTime<Utc>> {
        let orders = self.account.open_orders.iter().map(|o| o.updated_at);
        orders.chain(self.snapshot.as_ref().map(|s| s.ts)).max()
    }

    /// Decides what the new run starts with and which orders end here.
    fn plan(self, cfg: &InstanceCfg, meta: &StrategyMeta, now: DateTime<Utc>) -> Result<(StartState, Closed), String> {
        let down = self.alive().map_or_else(Duration::zero, |t| now - t);
        let lost = down > Duration::milliseconds(cfg.stale_ms.into());
        if let Some(p) = self.account.positions.iter().find(|p| !p.qty.is_zero() && !cfg.instruments.contains(&p.instrument)) {
            return Err(format!("holds {} of {}, which is not one of its instruments any more", p.qty, p.instrument));
        }
        let (mut open_orders, mut closed) = (Vec::new(), Vec::new());
        for o in self.account.open_orders {
            if o.status == OrderStatus::Pending {
                closed.push((o, "never acknowledged before the restart".to_owned()));
            } else if !cfg.instruments.contains(&o.req.instrument) {
                closed.push((o, "not an instrument of this instance any more".to_owned()));
            } else if lost {
                closed.push((o, format!("the host was down for {} s", down.num_seconds())));
            } else {
                open_orders.push(o);
            }
        }
        let saved = match self.snapshot.map(|s| serde_json::from_value::<Saved>(s.data)) {
            Some(Ok(s)) if s.strategy == meta.name && s.version == meta.version => Some(s),
            None => None,
            Some(other) => {
                let of = other.map_or_else(|e| format!("an unknown format ({e})"), |s| format!("{} version {}", s.strategy, s.version));
                let why = format!("the snapshot is of {of}, this is {} version {}", meta.name, meta.version);
                if !open_orders.is_empty() || self.account.positions.iter().any(|p| !p.qty.is_zero()) {
                    return Err(format!("{why}, and there is a position or an order; delete its row in st_snapshots to start without it"));
                }
                warn!(instance = %cfg.id, why, "snapshot not used");
                None
            }
        };
        // A changed deposit is money paid in or out, neither a profit nor a loss.
        let paid_in = saved.as_ref().map_or(Decimal::ZERO, |s| cfg.deposit - s.deposit);
        let equity = saved.as_ref().map(|s| s.equity + paid_in);
        let state = StartState {
            positions: self.account.positions,
            open_orders,
            day: self.account.day.map(|d| RiskDay { start_equity: d.start_equity + paid_in, ..d }),
            equity,
            // The kill was cleared, or we would not be here: start over as
            // `Account::set_killed` does.
            peak_equity: saved.as_ref().and_then(|s| if s.drawdown_kill { equity } else { Some(s.peak_equity + paid_in) }),
            marks: saved.as_ref().map(|s| s.marks.clone()).unwrap_or_default(),
            state: saved.and_then(|s| s.state),
        };
        Ok((state, closed))
    }
}

/// Ends the orders that did not survive, in one transaction.
async fn close(pool: &PgPool, account: &str, closed: Closed, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let (mut events, mut views) = (Vec::new(), Vec::new());
    for (view, reason) in closed {
        let (status, kind) = if view.status == OrderStatus::Pending {
            (OrderStatus::Rejected, ExecKind::Reject { reason })
        } else {
            (OrderStatus::Cancelled, ExecKind::Cancelled { reason })
        };
        let (client_id, instrument) = (view.req.client_id.clone(), view.req.instrument.clone());
        events.push(ExecEvent { ts: now, client_id, instrument, side: view.req.side, kind });
        views.push(OrderView { status, updated_at: now, ..view });
    }
    tm::record(pool, account, &events, &views, &[]).await
}

/// A core that may trade.
#[derive(Debug)]
pub struct Start {
    pub core: InstanceCore,
    pub generation: u64,
}

/// Turns a fresh account and a (warmed up) strategy into the core of a new
/// generation that goes on where the last run ended.
///
/// `Ok(Err(reason))`: the instance must stay stopped. It is killed in `desk`,
/// so the reason is alerted once and somebody has to clear it.
///
/// # Errors
/// On any database error.
pub async fn begin(
    pool: &PgPool,
    cfg: &InstanceCfg,
    mut account: Account,
    mut strategy: Box<dyn Strategy>,
    desk: &Desk,
    now: DateTime<Utc>,
) -> Result<Result<Start, String>, sqlx::Error> {
    let refuse = |why: String| {
        let reason = format!("not restored: {why}");
        error!(instance = %cfg.id, reason, "instance stays stopped");
        if let Err(e) = desk.kill(&cfg.id, &reason) {
            error!(instance = %cfg.id, error = %e, "no alert");
        }
        Ok(Err(reason))
    };
    let found = Found::load(pool, &cfg.id, now).await?;
    let alive = found.alive();
    let planned = found.reconcile().and_then(|()| found.plan(cfg, &strategy.meta(), now));
    let (state, closed) = match planned {
        Ok(plan) => plan,
        Err(why) => return refuse(why),
    };
    if let Err(why) = state.apply(&mut account, strategy.as_mut(), now) {
        return refuse(why);
    }
    let missed = {
        let mut watch = FundingWatch::default();
        watch.check(&account, alive.unwrap_or(now));
        watch.check(&account, now)
    };

    let generation = store::bump_generation(pool, &cfg.id, now).await?;
    let log = |kind: &str, detail: Value| EventRow {
        instance: Some(cfg.id.clone()),
        generation: Some(generation),
        ts: now,
        kind: kind.into(),
        detail,
    };
    let ended: BTreeMap<&str, &str> = closed.iter().map(|(o, why)| (o.req.client_id.as_str(), why.as_str())).collect();
    info!(
        instance = %cfg.id, generation, positions = state.positions.len(), orders = state.open_orders.len(), closed = ended.len(),
        snapshot = state.state.is_some(), "restored"
    );
    store::log_event(pool, &log("restore", json!({ "last_seen": alive, "start": state, "closed": ended }))).await?;
    for m in missed {
        warn!(instance = %cfg.id, instrument = %m.instrument, qty = %m.qty, "funding not booked: the host was down");
        let detail = json!({ "instrument": m.instrument.to_string(), "settled_at": m.at, "qty": m.qty, "why": "the host was down" });
        store::log_event(pool, &log("funding_unknown", detail)).await?;
    }
    close(pool, &store::account_id(&cfg.id), closed, now).await?;
    Ok(InstanceCore::new(cfg, account, strategy, generation, now)
        .map(|core| Start { core, generation })
        .map_err(|e: FieldError| e.to_string()))
}

// ---------------------------------------------------------------- warmup

/// Lets a strategy outlive the core it is warmed up in.
struct Shared(Arc<Mutex<Box<dyn Strategy>>>);

impl Shared {
    fn get(&self) -> MutexGuard<'_, Box<dyn Strategy>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Strategy for Shared {
    fn meta(&self) -> StrategyMeta {
        self.get().meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        self.get().subscriptions()
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        self.get().on_start(ctx);
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        self.get().on_event(ev, ctx);
    }

    fn on_stop(&mut self, ctx: &mut Ctx<'_>) {
        self.get().on_stop(ctx);
    }

    fn snapshot(&self) -> Value {
        self.get().snapshot()
    }

    fn restore(&mut self, snapshot: &Value) -> Result<(), String> {
        self.get().restore(snapshot)
    }
}

/// Runs a strategy over recorded history before it trades, as the warmup of a
/// replay does: ticks, stale data and muted orders included. The strategy sees
/// a flat account. Its timers end here; `on_start` is called again by the run
/// that follows.
pub struct Warmup {
    core: InstanceCore,
    strategy: Arc<Mutex<Box<dyn Strategy>>>,
    watch: StaleWatch,
    next_tick: DateTime<Utc>,
}

impl Warmup {
    /// `account` is a fresh one, for the warmup alone.
    ///
    /// # Errors
    /// An instrument of `cfg` that `account` does not know, or why the strategy
    /// did not start.
    pub fn new(cfg: &InstanceCfg, account: Account, strategy: Box<dyn Strategy>, from: DateTime<Utc>) -> Result<Self, String> {
        let strategy = Arc::new(Mutex::new(strategy));
        // Generation 0 is never traded, so no order id is used twice.
        let core = InstanceCore::new(cfg, account, Box::new(Shared(Arc::clone(&strategy))), 0, from).map_err(|e| e.to_string())?;
        let watch = StaleWatch::new(Duration::milliseconds(cfg.stale_ms.into()));
        let mut warmup = Self { core, strategy, watch, next_tick: from + Duration::milliseconds(TICK_MS) };
        warmup.step(from, InputKind::Start { warmup: true })?;
        Ok(warmup)
    }

    /// Feeds everything `source` has.
    ///
    /// # Errors
    /// A database error, rows whose order cannot be trusted, or [`Self::feed`].
    pub async fn run(&mut self, mut source: PfSource) -> Result<(), String> {
        for venue in source.venues_without_clock() {
            warn!(venue, "no clock offset recorded; its receive times are used as they are");
        }
        while let Some(rows) = source.next_chunk().await.map_err(|e| format!("{e:#}"))? {
            self.feed(rows)?;
        }
        if source.bad_rows() > 0 {
            warn!(rows = source.bad_rows(), "unusable rows of history skipped");
        }
        if source.late_rows() > 0 {
            return Err(format!("{} rows of history are out of order: the recorded clock offsets are wrong", source.late_rows()));
        }
        Ok(())
    }

    /// Feeds rows in the order of [`super::source_pf::order_rows`].
    ///
    /// # Errors
    /// The strategy stopped.
    pub fn feed(&mut self, rows: Vec<Timed>) -> Result<(), String> {
        for Timed { at, event } in rows {
            self.advance(at)?;
            self.watch.observe(&event, at);
            self.step(at, InputKind::Market(event))?;
        }
        Ok(())
    }

    /// Ends the history at `now` and gives the strategy back. A hole between the
    /// last row and `now` is reported to it like any other.
    ///
    /// # Errors
    /// The strategy stopped.
    pub fn finish(mut self, now: DateTime<Utc>) -> Result<Box<dyn Strategy>, String> {
        self.advance(now)?;
        let Self { core, strategy, .. } = self;
        drop(core);
        let strategy = Arc::try_unwrap(strategy).map_err(|_| "the warmup still holds the strategy")?;
        Ok(strategy.into_inner().unwrap_or_else(PoisonError::into_inner))
    }

    /// Everything the clock causes up to and including `to`.
    fn advance(&mut self, to: DateTime<Utc>) -> Result<(), String> {
        while self.next_tick <= to {
            let now = self.next_tick;
            self.next_tick = now + Duration::milliseconds(TICK_MS);
            for instrument in self.watch.check(now) {
                self.step(now, InputKind::Stale { instrument, reason: "no quotes".into() })?;
            }
            self.step(now, InputKind::Tick)?;
        }
        Ok(())
    }

    fn step(&mut self, at: DateTime<Utc>, kind: InputKind) -> Result<(), String> {
        let out = self.core.step(Input { at, kind }).map_err(|e| format!("warmup: {e}"))?;
        if let Some(order) = out.intents.first() {
            return Err(format!("warmup: order {} was not muted", order.client_id));
        }
        match self.core.state() {
            State::Warmup => Ok(()),
            State::Stopped { reason } => Err(format!("warmup: {reason}")),
            other => Err(format!("warmup: unexpected state {other:?}")),
        }
    }
}
