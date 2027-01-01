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
//! - An instance that is killed and still holds a position is started all the
//!   same, but only to close it ([`way`], [`Way::Close`]): no warmup, its
//!   strategy is never called, every stored order ends, and the state of the
//!   strategy stays in the snapshot for the start after the kill is cleared.
//! - Resting orders survive only a break shorter than `stale_ms`, like a break
//!   of the feed. After a longer one nobody knows whether they were filled.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{ExecEvent, ExecKind, InstrumentId, OrderStatus, OrderView, Position, Subscription};
use sqlx::{PgPool, Row};
use tracing::{error, info, warn};

use super::config::InstanceCfg;
use super::core::{Input, InputKind, InstanceCore, State};
use super::ctx::Ctx;
use super::event::Event;
use super::fence::Db;
use super::health::FundingWatch;
use super::host::admit;
use super::journal;
use super::kill::Desk;
use super::params::FieldError;
use super::replay::{StaleWatch, TICK_MS};
use super::source_pf::{PfSource, Timed};
use super::stats::Totals;
use super::store::{self, DesiredState, EventRow, Lifecycle, Snapshot};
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
    /// `None` in the snapshots of builds without stats.
    #[serde(default)]
    pub stats: Option<Totals>,
}

impl Saved {
    #[must_use]
    pub fn new(cfg: &InstanceCfg, version: u32, state: Option<Value>, account: &Account, stats: &Totals) -> Self {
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
            stats: Some(stats.clone()),
        }
    }
}

/// Everything a restored core starts with. It goes into the event log of the
/// start and into the header of a capture, whose replay starts from it.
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
    #[serde(default)]
    pub stats: Option<Totals>,
}

impl StartState {
    /// Puts the state into a fresh account and its strategy.
    ///
    /// # Errors
    /// The strategy refuses its snapshot.
    pub fn apply(&self, account: &mut Account, strategy: &mut dyn Strategy, now: DateTime<Utc>) -> Result<(), String> {
        account.restore(&self.positions, &self.marks, &self.open_orders, now)?;
        let equity = self.equity.unwrap_or_else(|| account.equity());
        account.restore_day(self.day.clone().unwrap_or(RiskDay { day: now.date_naive(), start_equity: equity, lock: None }));
        account.restore_peak(self.peak_equity.unwrap_or(equity));
        let Some(state) = &self.state else { return Ok(()) };
        catch_unwind(AssertUnwindSafe(|| strategy.restore(state)))
            .unwrap_or_else(|_| Err("panic".into()))
            .map_err(|e| format!("the strategy does not take its snapshot: {e}"))
    }
}

// ---------------------------------------------------------------- how to start

/// What a start of one instance may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    Trade,
    /// Killed, and why, with open positions in these: the host only deals with them.
    Close { reason: String, held: BTreeSet<InstrumentId> },
    /// Nothing, and why.
    Blocked(String),
}

/// Registers the instance ([`admit`]) and decides what its start may do. Only a
/// kill leads to [`Way::Close`]; an instance the owner stopped, or that is not
/// a paper one, is left alone even then.
///
/// # Errors
/// On any database error.
pub async fn way(db: impl Into<Db>, cfg: &InstanceCfg, desk: &Desk, now: DateTime<Utc>) -> Result<Way, sqlx::Error> {
    let db = db.into();
    let pool = db.pool();
    // The kill file may be newer than what the database says.
    let Some(reason) = admit(&db, cfg, now).await?.or_else(|| desk.reason(&cfg.id)) else { return Ok(Way::Trade) };
    let row = store::instance(pool, &cfg.id).await?.ok_or(sqlx::Error::RowNotFound)?;
    if !desk.is_killed(&cfg.id) || row.lifecycle != Lifecycle::Paper || row.desired != DesiredState::Running {
        return Ok(Way::Blocked(reason));
    }
    let stored = tm::load(pool, &store::account_id(&cfg.id), now.date_naive()).await?;
    let held: BTreeSet<InstrumentId> = stored.positions.into_iter().filter(|p| !p.qty.is_zero()).map(|p| p.instrument).collect();
    Ok(if held.is_empty() { Way::Blocked(reason) } else { Way::Close { reason, held } })
}

/// What an instance without a task left open, at the last known prices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub positions: Vec<Position>,
    pub equity: Decimal,
    pub unrealized: Decimal,
    /// Exposure. Where position and fills differ, of the larger one.
    pub gross: Decimal,
}

/// `None`: the instance holds nothing.
///
/// # Errors
/// On any database error.
pub async fn held(pool: &PgPool, cfg: &InstanceCfg, now: DateTime<Utc>) -> Result<Option<Held>, sqlx::Error> {
    Ok(Found::load(pool, &cfg.id, now).await?.held(cfg.deposit))
}

/// What a start that only closes carries along.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosingOnly {
    /// The snapshot it found. `None`: there is none, or of an unknown format;
    /// then none is written either.
    pub saved: Option<Saved>,
}

impl ClosingOnly {
    /// Snapshot of the closing run `new`: the strategy never ran in it, so its
    /// state is still the one of the run before.
    #[must_use]
    pub fn keep(&self, new: Saved) -> Option<Saved> {
        let old = self.saved.clone()?;
        let drawdown_kill = old.drawdown_kill || new.drawdown_kill;
        Some(Saved { strategy: old.strategy, version: old.version, state: old.state, drawdown_kill, ..new })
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

    /// The snapshot, of whatever version, if it can be read.
    fn saved(&self) -> Option<Saved> {
        serde_json::from_value(self.snapshot.as_ref()?.data.clone()).ok()
    }

    fn held(&self, deposit: Decimal) -> Option<Held> {
        let marks = self.saved().map(|s| s.marks).unwrap_or_default();
        let mut positions = self.account.positions.clone();
        for (id, sum) in self.fills.iter().filter(|(_, sum)| !sum.qty.is_zero()) {
            // Only its fills are left of it.
            let Ok(id) = id.parse::<InstrumentId>() else { continue };
            if positions.iter().all(|p| p.instrument != id) {
                positions.push(Position { qty: sum.qty, avg_entry: (sum.cash / sum.qty).abs(), ..Position::flat(id, Decimal::ONE) });
            }
        }
        let (mut equity, mut unrealized, mut gross) = (deposit, Decimal::ZERO, Decimal::ZERO);
        for p in &positions {
            let id = p.instrument.to_string();
            let fills = self.fills.get(&id).cloned().unwrap_or_default();
            let mark = marks.get(&id).copied().unwrap_or(p.avg_entry);
            // A flat position has no entry price any more.
            let paid = || if fills.qty.is_zero() { Decimal::ZERO } else { (fills.cash / fills.qty).abs() };
            let price = if mark.is_zero() { paid() } else { mark };
            equity += p.net(mark);
            unrealized += p.unrealized(mark);
            gross += p.qty.abs().max(fills.qty.abs()) * p.contract_size * price;
        }
        let open = positions.iter().any(|p| !p.qty.is_zero()) || self.fills.values().any(|f| !f.qty.is_zero());
        open.then_some(Held { positions, equity, unrealized, gross })
    }

    /// Last moment the instance was known to run.
    fn alive(&self) -> Option<DateTime<Utc>> {
        let orders = self.account.open_orders.iter().map(|o| o.updated_at);
        orders.chain(self.snapshot.as_ref().map(|s| s.ts)).max()
    }

    /// Decides what the new run starts with and which orders end here. A run that
    /// only closes keeps no order, so none can fill behind the closing one.
    fn plan(self, cfg: &InstanceCfg, meta: &StrategyMeta, now: DateTime<Utc>, closing: bool) -> Result<(StartState, Closed), String> {
        let down = self.alive().map_or_else(Duration::zero, |t| now - t);
        let lost = down > Duration::milliseconds(cfg.stale_ms.into());
        if let Some(p) = self.account.positions.iter().find(|p| !p.qty.is_zero() && !cfg.instruments.contains(&p.instrument)) {
            return Err(format!("holds {} of {}, which is not one of its instruments any more", p.qty, p.instrument));
        }
        let (mut open_orders, mut closed) = (Vec::new(), Vec::new());
        for o in self.account.open_orders {
            if o.status == OrderStatus::Pending {
                closed.push((o, "never acknowledged before the restart".to_owned()));
            } else if closing {
                closed.push((o, "killed: only the position is closed".to_owned()));
            } else if !cfg.instruments.contains(&o.req.instrument) {
                closed.push((o, "not an instrument of this instance any more".to_owned()));
            } else if lost {
                closed.push((o, format!("the host was down for {} s", down.num_seconds())));
            } else {
                open_orders.push(o);
            }
        }
        let saved = match self.snapshot.map(|s| serde_json::from_value::<Saved>(s.data)) {
            Some(Ok(s)) if closing || (s.strategy == meta.name && s.version == meta.version) => Some(s),
            None => None,
            Some(_) if closing => None,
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
            // The kill was cleared, or we would only close: start over as
            // `Account::set_killed` does.
            peak_equity: saved.as_ref().and_then(|s| if s.drawdown_kill && !closing { equity } else { Some(s.peak_equity + paid_in) }),
            marks: saved.as_ref().map(|s| s.marks.clone()).unwrap_or_default(),
            stats: saved.as_ref().and_then(|s| s.stats.clone()),
            state: if closing { None } else { saved.and_then(|s| s.state) },
        };
        Ok((state, closed))
    }
}

/// Ends the orders that did not survive, in one transaction.
async fn close(db: &Db, account: &str, closed: Closed, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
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
    if events.is_empty() {
        return Ok(());
    }
    let mut tx = db.begin().await?;
    tm::record_on(&mut tx, account, &events, &views, &[]).await?;
    tx.commit().await
}

/// A core that may trade, or only close.
#[derive(Debug)]
pub struct Start {
    pub core: InstanceCore,
    pub generation: u64,
    /// What it went on from, for the stats and a capture.
    pub state: StartState,
    /// Of a start that only closes.
    pub closing: Option<ClosingOnly>,
}

/// Turns a fresh account and a (warmed up) strategy into the core of a new
/// generation that goes on where the last run ended, or, with `closing`, only
/// deals with its position ([`Way::Close`]).
///
/// `Ok(Err(reason))`: the instance must stay stopped. It is killed in `desk`,
/// so the reason is alerted once and somebody has to clear it.
///
/// # Errors
/// On any database error.
pub async fn begin(
    db: impl Into<Db>,
    cfg: &InstanceCfg,
    account: Account,
    strategy: Box<dyn Strategy>,
    desk: &Desk,
    now: DateTime<Utc>,
    closing: bool,
) -> Result<Result<Start, String>, sqlx::Error> {
    begin_journaled(db, cfg, account, strategy, desk, now, closing, None).await
}

/// [`begin`] of a host with a write-ahead journal (F3-30) at `journal`: its
/// orders the database does not have are stored first, so the restore closes
/// them like any order that was never acknowledged. A journal that cannot be
/// read or disagrees with the database stops the start like a failed audit.
///
/// # Errors
/// On any database error.
#[allow(clippy::too_many_arguments)]
pub async fn begin_journaled(
    db: impl Into<Db>,
    cfg: &InstanceCfg,
    mut account: Account,
    mut strategy: Box<dyn Strategy>,
    desk: &Desk,
    now: DateTime<Utc>,
    closing: bool,
    journal: Option<&Path>,
) -> Result<Result<Start, String>, sqlx::Error> {
    let db = &db.into();
    let refuse = |why: String| {
        let reason = format!("not restored: {why}");
        error!(instance = %cfg.id, reason, "instance stays stopped");
        if let Err(e) = desk.kill(&cfg.id, &reason) {
            error!(instance = %cfg.id, error = %e, "no alert");
        }
        Ok(Err(reason))
    };
    // Also without `journal:`: one an unclean stop left must be stored (J-01).
    let recovered = match journal::recover(db, journal, &cfg.id).await? {
        Ok(ids) => ids,
        Err(why) => return refuse(why),
    };
    let found = Found::load(db.pool(), &cfg.id, now).await?;
    let alive = found.alive();
    let kept = closing.then(|| ClosingOnly { saved: found.saved() });
    let planned = found.reconcile().and_then(|()| found.plan(cfg, &strategy.meta(), now, closing));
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

    let mut tx = db.begin().await?;
    let generation = store::bump_generation(&mut *tx, &cfg.id, now).await?;
    tx.commit().await?;
    db.ran(&cfg.id, generation);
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
        snapshot = state.state.is_some(), closing, "restored"
    );
    let mut tx = db.begin().await?;
    store::log_event(&mut *tx, &log("restore", json!({ "last_seen": alive, "start": state, "closed": ended, "closing_only": closing }))).await?;
    if !recovered.is_empty() {
        store::log_event(&mut *tx, &log("journal_recovered", json!({ "client_ids": recovered }))).await?;
    }
    for m in missed {
        warn!(instance = %cfg.id, instrument = %m.instrument, qty = %m.qty, "funding not booked: the host was down");
        let detail = json!({ "instrument": m.instrument.to_string(), "settled_at": m.at, "qty": m.qty, "why": "the host was down" });
        store::log_event(&mut *tx, &log("funding_unknown", detail)).await?;
    }
    tx.commit().await?;
    close(db, &store::account_id(&cfg.id), closed, now).await?;
    Ok(InstanceCore::new(cfg, account, strategy, generation, now)
        .map(|core| Start { core, generation, state, closing: kept })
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

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;
    use shared_core::market::{MdEvent, MdPayload, OrderKind, OrderRequest};
    use shared_core::types::Side;

    use super::super::core::build_account;
    use super::super::ctx::NewOrder;
    use super::super::testkit::{book, btc, cfg, instrument, limit, schedules, t, Scripted};
    use super::*;
    use crate::platform::strategies::probe;

    /// Bought 3 at 100, sold 1 at 110, fees 0.2, contracts of half a coin.
    fn found() -> Found {
        let position = Position {
            qty: dec!(2),
            avg_entry: dec!(100),
            realized: dec!(5),
            fees: dec!(0.2),
            funding: dec!(-7),
            ..Position::flat(btc(), dec!(0.5))
        };
        let mut found = Found::default();
        found.account.positions = vec![position];
        found.fills.insert(btc().to_string(), FillSum { qty: dec!(2), fees: dec!(0.2), cash: dec!(-190) });
        found
    }

    fn order(id: &str, status: OrderStatus, at: i64) -> OrderView {
        let new = limit(Side::Buy, dec!(1), dec!(99));
        let req = OrderRequest {
            client_id: id.into(),
            instrument: new.instrument,
            side: new.side,
            qty: new.qty,
            kind: new.kind,
            tif: new.tif,
            reduce_only: false,
        };
        OrderView { req, status, filled_qty: Decimal::ZERO, avg_price: None, queue_ahead: None, triggered: false, created_at: t(0), updated_at: t(at) }
    }

    fn saved() -> Saved {
        Saved {
            strategy: "probe".into(),
            version: 1,
            state: Some(json!({ "entry": null, "exit": null })),
            deposit: dec!(10000),
            equity: dec!(10100),
            peak_equity: dec!(10500),
            drawdown_kill: false,
            marks: BTreeMap::new(),
            stats: None,
        }
    }

    #[test]
    fn should_hand_over_the_stats_and_take_a_snapshot_without_them() {
        let stats = Totals { fills: 3, spread: dec!(1.25), ..Totals::default() };
        let start = |data: Value| plan(Found { snapshot: Some(Snapshot { generation: 1, ts: t(0), data }), ..Found::default() }, 0).unwrap().0;
        assert_eq!(start(json!(Saved { stats: Some(stats.clone()), ..saved() })).stats, Some(stats));
        let mut old = json!(saved());
        old.as_object_mut().unwrap().remove("stats").expect("the field of this build");
        let state = start(old);
        assert_eq!((state.stats, state.peak_equity), (None, Some(dec!(10500))), "the rest of it still counts");
    }

    fn snapshot(saved: &Saved, at: i64) -> Snapshot {
        Snapshot { generation: 1, ts: t(at), data: json!(saved) }
    }

    fn plan(found: Found, now: i64) -> Result<(StartState, Closed), String> {
        found.plan(&cfg(50), &probe::meta(), t(now), false)
    }

    #[test]
    fn should_only_close_keep_no_order_and_hand_the_old_state_on() {
        let old = Saved { drawdown_kill: true, version: 2, marks: [(btc().to_string(), dec!(90))].into(), ..saved() };
        let mut f = Found { snapshot: Some(snapshot(&old, 1_000)), ..found() };
        f.account.open_orders = vec![order("a", OrderStatus::Open, 900), order("b", OrderStatus::Pending, 1_000)];
        let kept = ClosingOnly { saved: f.saved() };
        let (state, closed) = f.plan(&cfg(50), &probe::meta(), t(1_100), true).unwrap();
        assert_eq!((state.open_orders.len(), closed.len()), (0, 2), "also after a short break");
        assert_eq!((state.state, state.peak_equity, state.marks), (None, Some(dec!(10500)), old.marks.clone()), "killed still, so no new peak");
        assert_eq!(state.positions.len(), 1);

        let new = Saved { version: 1, state: None, drawdown_kill: false, equity: dec!(9000), ..saved() };
        let next = kept.keep(new.clone()).unwrap();
        assert_eq!((next.version, next.state, next.drawdown_kill, next.equity), (2, old.state, true, dec!(9000)));

        // Nothing to understand: closing needs no more than the position, and the row stays as it is.
        let odd = Found { snapshot: Some(Snapshot { generation: 1, ts: t(0), data: json!({ "from": "an older host" }) }), ..found() };
        let kept = ClosingOnly { saved: odd.saved() };
        assert_eq!(kept.keep(new), None);
        assert_eq!(odd.plan(&cfg(50), &probe::meta(), t(0), true).unwrap().0.positions.len(), 1);
    }

    #[test]
    fn should_value_what_an_instance_without_a_task_holds() {
        assert_eq!(Found::default().held(dec!(10000)), None);
        // 2 contracts of half a coin at 100, realized 5, fees 0.2, funding -7.
        let held = found().held(dec!(10000)).unwrap();
        assert_eq!((held.equity, held.unrealized, held.gross), (dec!(9997.8), dec!(0), dec!(100)), "at the entry, no price is known");
        let marks = [(btc().to_string(), dec!(90))].into();
        let mut f = Found { snapshot: Some(snapshot(&Saved { marks, ..saved() }, 0)), ..found() };
        let held = f.held(dec!(10000)).unwrap();
        assert_eq!((held.equity, held.unrealized, held.gross), (dec!(9987.8), dec!(-10), dec!(90)));
        // Position and fills differ: the larger one counts.
        f.fills.get_mut(&btc().to_string()).unwrap().qty = dec!(-4);
        assert_eq!(f.held(dec!(10000)).unwrap().gross, dec!(180));
        f.account.positions.clear();
        f.snapshot = None;
        f.fills.insert(btc().to_string(), FillSum { qty: dec!(2), fees: dec!(0), cash: dec!(-190) });
        let held = f.held(dec!(10000)).unwrap();
        assert_eq!((held.positions[0].qty, held.gross), (dec!(2), dec!(190)), "only the fills are left");
        let mut flat = found();
        flat.account.positions[0].qty = Decimal::ZERO;
        flat.fills.get_mut(&btc().to_string()).unwrap().qty = Decimal::ZERO;
        assert_eq!(flat.held(dec!(10000)), None);
    }

    type Damage = fn(&mut Found);

    struct Panics;
    impl Strategy for Panics {
        fn meta(&self) -> StrategyMeta {
            probe::meta()
        }
        fn subscriptions(&self) -> Vec<Subscription> {
            Vec::new()
        }
        fn on_start(&mut self, _: &mut Ctx<'_>) {}
        fn on_event(&mut self, _: &Event, _: &mut Ctx<'_>) {}
        fn on_stop(&mut self, _: &mut Ctx<'_>) {}
        fn snapshot(&self) -> Value {
            Value::Null
        }
        fn restore(&mut self, _: &Value) -> Result<(), String> {
            panic!("injected")
        }
    }

    #[test]
    fn should_accept_only_the_position_its_fills_add_up_to() {
        assert_eq!(found().reconcile(), Ok(()), "funding has no fills");
        let cases: [(&str, Damage); 8] = [
            ("position of", |f| f.account.positions[0].qty += dec!(0.000000001)),
            ("fees of", |f| f.account.positions[0].fees += dec!(0.000002)),
            ("realized of", |f| f.account.positions[0].realized -= dec!(0.000002)),
            ("realized of", |f| f.account.positions[0].avg_entry += dec!(0.001)),
            ("position of", |f| f.account.positions.clear()),
            ("position of", |f| f.fills.clear()),
            ("is filled 0, its fills say 1", |f| {
                f.account.open_orders.push(order("a", OrderStatus::Open, 0));
                f.filled.insert("a".into(), dec!(1));
            }),
            ("is filled 1, its fills say 0", |f| {
                f.account.open_orders.push(OrderView { filled_qty: dec!(1), ..order("a", OrderStatus::PartiallyFilled, 0) });
            }),
        ];
        for (n, (why, damage)) in cases.into_iter().enumerate() {
            let mut f = found();
            damage(&mut f);
            let e = f.reconcile().unwrap_err();
            assert!(e.contains(why), "{n}: {e}");
        }
        // Rounding of the average entry is no mismatch.
        let mut f = found();
        f.account.positions[0].realized += dec!(0.0000005);
        f.account.positions[0].fees -= dec!(0.0000005);
        assert_eq!(f.reconcile(), Ok(()));
        assert_eq!(Found::default().reconcile(), Ok(()), "a new instance");
    }

    #[test]
    fn should_keep_only_acknowledged_orders_after_a_break_shorter_than_stale() {
        let with = |now| {
            let mut f = Found { snapshot: Some(snapshot(&saved(), 1_000)), ..found() };
            f.account.open_orders = vec![order("a", OrderStatus::Open, 500), order("b", OrderStatus::Pending, 2_000)];
            plan(f, now).unwrap()
        };
        // The last sign of life is the newer order, not the snapshot.
        let (state, closed) = with(7_000);
        assert_eq!(state.open_orders.iter().map(|o| o.req.client_id.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(closed.iter().map(|(o, why)| (o.req.client_id.as_str(), why.as_str())).collect::<Vec<_>>(), [(
            "b",
            "never acknowledged before the restart"
        )]);
        let (state, closed) = with(7_001);
        assert!(state.open_orders.is_empty());
        assert_eq!(closed[0].1, "the host was down for 5 s");
        assert_eq!(closed[1].1, "never acknowledged before the restart", "also after a long one");
    }

    #[test]
    fn should_refuse_a_position_but_close_an_order_of_a_dropped_instrument() {
        let eth: InstrumentId = "binance_usdm:ETHUSDT:perp".parse().unwrap();
        let mut f = found();
        f.account.positions[0].instrument = eth.clone();
        let e = plan(f, 0).unwrap_err();
        assert!(e.contains("holds 2 of binance_usdm:ETHUSDT:perp"), "{e}");

        let mut f = Found::default();
        f.account.positions = vec![Position { realized: dec!(5), ..Position::flat(eth.clone(), Decimal::ONE) }];
        let mut o = order("a", OrderStatus::Open, 0);
        o.req.instrument = eth;
        f.account.open_orders = vec![o];
        let (state, closed) = plan(f, 0).unwrap();
        assert_eq!((state.positions.len(), closed.len()), (1, 1), "a flat one still holds its profit");
        assert!(closed[0].1.contains("not an instrument"));
    }

    #[test]
    fn should_use_a_snapshot_of_this_strategy_and_version_only() {
        let others = [
            json!(Saved { version: 2, ..saved() }),
            json!(Saved { strategy: "grid".into(), ..saved() }),
            json!({ "from": "an older host" }),
        ];
        for data in others {
            let snapshot = || Some(Snapshot { data: data.clone(), ..snapshot(&saved(), 0) });
            let (state, _) = plan(Found { snapshot: snapshot(), ..Found::default() }, 0).unwrap();
            assert_eq!((state.state, state.equity, state.peak_equity), (None, None, None));
            let e = plan(Found { snapshot: snapshot(), ..found() }, 0).unwrap_err();
            assert!(e.contains("this is probe version 1"), "{e}");
            let mut f = Found { snapshot: snapshot(), ..Found::default() };
            f.account.open_orders = vec![order("a", OrderStatus::Open, 0)];
            assert!(plan(f, 0).is_err());
        }
        let (state, _) = plan(Found { snapshot: Some(snapshot(&saved(), 0)), ..found() }, 0).unwrap();
        assert_eq!((state.state, state.equity, state.peak_equity), (saved().state, Some(dec!(10100)), Some(dec!(10500))));
    }

    #[test]
    fn should_move_every_reference_by_what_was_paid_in() {
        let day = RiskDay { day: t(0).date_naive(), start_equity: dec!(9900), lock: None };
        let with = |s: Saved| {
            let mut f = Found { snapshot: Some(snapshot(&s, 0)), ..Found::default() };
            f.account.day = Some(day.clone());
            let (state, _) = plan(f, 0).unwrap();
            (state.day.unwrap().start_equity, state.equity.unwrap(), state.peak_equity.unwrap())
        };
        assert_eq!(with(saved()), (dec!(9900), dec!(10100), dec!(10500)));
        let smaller = Saved { deposit: dec!(7000), ..saved() };
        assert_eq!(with(smaller), (dec!(12900), dec!(13100), dec!(13500)));
        let cleared = Saved { drawdown_kill: true, ..saved() };
        assert_eq!(with(cleared), (dec!(9900), dec!(10100), dec!(10100)), "a new peak");
    }

    #[test]
    fn should_apply_the_stored_day_or_begin_one_and_not_survive_a_panic() {
        let apply = |state: &StartState, strategy: &mut dyn Strategy| {
            let mut account = build_account(&cfg(50), &[instrument()], schedules(), t(0)).unwrap();
            state.apply(&mut account, strategy, t(0)).map(|()| account)
        };
        let mut quiet = Scripted::new(|_, _| {});
        let (mut state, _) = plan(Found { snapshot: Some(snapshot(&Saved { state: None, ..saved() }, 0)), ..Found::default() }, 0).unwrap();
        let account = apply(&state, &mut quiet).unwrap();
        assert_eq!((account.risk_day().start_equity, account.peak_equity()), (dec!(10100), dec!(10500)));
        state.day = Some(RiskDay { day: t(0).date_naive(), start_equity: dec!(9000), lock: None });
        assert_eq!(apply(&state, &mut quiet).unwrap().risk_day().start_equity, dec!(9000));

        state.state = Some(Value::Null);
        assert!(apply(&state, &mut Panics).unwrap_err().contains("panic"));
    }

    // ------------------------------------------------------------ warmup

    fn warmup(strategy: Scripted) -> Result<Warmup, String> {
        let cfg = cfg(50);
        let account = build_account(&cfg, &[instrument()], schedules(), t(0)).unwrap();
        Warmup::new(&cfg, account, Box::new(strategy), t(0))
    }

    fn row(ms: i64) -> Timed {
        let Input { kind: InputKind::Market(event), .. } = book(ms, dec!(100), dec!(100.1)) else { unreachable!() };
        Timed { at: t(ms), event }
    }

    fn is_book(ev: Option<&Event>) -> bool {
        matches!(ev, Some(Event::Market(MdEvent { payload: MdPayload::Book(_), .. })))
    }

    #[test]
    fn should_mute_every_order_of_the_warmup() {
        let strategy = Scripted::new(|ev, ctx| {
            if is_book(ev) {
                ctx.submit(NewOrder { kind: OrderKind::Market, ..limit(Side::Buy, dec!(1), dec!(1)) });
            }
        });
        let seen = strategy.seen();
        let mut w = warmup(strategy).unwrap();
        w.feed((1..=20).map(|n| row(n * 100)).collect()).unwrap();
        w.finish(t(2_500)).unwrap();
        let seen = seen.lock().unwrap();
        let count = |f: fn(&Event) -> bool| seen.iter().filter(|e| f(e)).count();
        assert_eq!(count(|e| matches!(e, Event::Refused { code, .. } if code == "warmup")), 20);
        assert_eq!(count(|e| matches!(e, Event::Exec(_))), 0);
    }

    #[test]
    fn should_tell_the_strategy_about_holes_in_and_after_the_history() {
        let strategy = Scripted::new(|_, _| {});
        let seen = strategy.seen();
        let mut w = warmup(strategy).unwrap();
        // Silence of 10 s twice; stale after 5.
        w.feed(vec![row(100), row(10_100)]).unwrap();
        let holes = || seen.lock().unwrap().iter().filter(|e| matches!(e, Event::Stale(_))).count();
        assert_eq!(holes(), 1);
        w.finish(t(20_100)).unwrap();
        assert_eq!(holes(), 2, "the last rows are too old to trade on");
    }

    #[test]
    fn should_not_hand_over_a_strategy_that_failed_in_the_warmup() {
        assert!(warmup(Scripted::new(|ev, _| assert!(ev.is_some(), "injected"))).err().unwrap().contains("warmup"));
        let mut w = warmup(Scripted::new(|ev, _| assert!(!is_book(ev), "injected"))).unwrap();
        assert!(w.feed(vec![row(100)]).unwrap_err().contains("injected"));
    }
}
