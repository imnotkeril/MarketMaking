//! Persistence of the strategy runtime (migration 023, `st_*`).
//!
//! Orders, fills, positions and risk days are the `tm_*` tables, written
//! through [`crate::platform::terminal::store`] under [`account_id`]. The one
//! addition is [`write_intents`]: the write-ahead of one step's orders, all or
//! nothing. JSON goes through text casts (the workspace sqlx has no `json`
//! feature).
//!
//! An order the gate or engine never took still has its `pending` row: the host
//! must close it with [`terminal_store::record_reject`], or a restore would
//! bring it back.

use std::fmt;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use shared_core::market::OrderRequest;
use sqlx::postgres::PgRow;
use sqlx::{PgExecutor, PgPool, Row};

use super::config::InstanceCfg;
use super::fence::Db;
use crate::platform::terminal::{store as terminal_store, RiskDay};

/// Same file the sqlx migrator embeds for `mm_bot` (idempotent, see its header).
const SCHEMA: &str = include_str!("../../../../../migrations/20260101000023_strategies.up.sql");
/// Index of the order history, same rules.
const ORDERS_BY_TIME: &str = include_str!("../../../../../migrations/20260101000024_orders_by_time.up.sql");

/// Applies the `tm_*` schema the runtime reuses, then the `st_*` one.
///
/// # Errors
/// On any SQL error.
pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    terminal_store::ensure_schema(pool).await?;
    sqlx::raw_sql(SCHEMA).execute(pool).await?;
    sqlx::raw_sql(ORDERS_BY_TIME).execute(pool).await.map(|_| ())
}

/// Advisory lock ("opsmove" in ASCII) of `tm_move_orders`, the job that moves
/// finished orders to `tm_orders_old` (OPS-03, `scripts/ops/history`).
const MOVE_LOCK: i64 = 0x006f_7073_6d6f_7665;

/// Where every order of a strategy is found: `tm_orders`, or the view over it
/// and the archive once OPS-03 was applied to this database. The archive holds
/// finished orders only, so what wants open ones reads `tm_orders`.
///
/// # Errors
/// On any SQL error.
pub async fn all_orders(db: impl PgExecutor<'_>) -> Result<&'static str, sqlx::Error> {
    let archive: bool = sqlx::query_scalar("SELECT to_regclass('tm_orders_all') IS NOT NULL").fetch_one(db).await?;
    Ok(if archive { "tm_orders_all" } else { "tm_orders" })
}

/// The `tm_*` account of an instance (same as `core::build_account`).
#[must_use]
pub fn account_id(instance: &str) -> String {
    format!("st:{instance}")
}

/// Identity of strategy + parameters: FNV-1a over JSON with sorted keys, 16 hex
/// digits. Instances with equal hashes trade the same rules.
#[must_use]
pub fn params_hash(strategy: &str, params: &Map<String, Value>) -> String {
    fn canonical(v: &Value, out: &mut String) {
        match v {
            Value::Object(map) => object(map, out),
            Value::Array(items) => {
                out.push('[');
                for item in items {
                    canonical(item, out);
                    out.push(',');
                }
                out.push(']');
            }
            scalar => out.push_str(&scalar.to_string()),
        }
    }
    fn object(map: &Map<String, Value>, out: &mut String) {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort_unstable();
        out.push('{');
        for key in keys {
            out.push_str(&Value::from(key.as_str()).to_string());
            out.push(':');
            canonical(&map[key.as_str()], out);
            out.push(',');
        }
        out.push('}');
    }
    let mut text = Value::from(strategy).to_string();
    object(params, &mut text);
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}")
}

/// Position of a strategy in its life (BLUEPRINT ADR-P2; there is no `live`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    Candidate,
    Paper,
    Retired,
}

/// What the owner wants; the host makes it so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesiredState {
    Running,
    Stopped,
}

/// A kill switch that is on, with its reason; `None` = off.
pub type Kill = Option<String>;

/// One row of `st_instances`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceRow {
    pub config: InstanceCfg,
    pub params_hash: String,
    pub lifecycle: Lifecycle,
    pub desired: DesiredState,
    pub generation: u64,
    pub kill: Kill,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn decode<E: std::error::Error + Send + Sync + 'static>(e: E) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(e))
}

fn enum_text<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|j| j.as_str().map(str::to_owned)).unwrap_or_default()
}

fn text_enum<T: DeserializeOwned>(row: &PgRow, column: &str) -> Result<T, sqlx::Error> {
    serde_json::from_value(Value::String(row.try_get(column)?)).map_err(decode)
}

fn from_json<T: DeserializeOwned>(row: &PgRow, column: &str) -> Result<T, sqlx::Error> {
    serde_json::from_str(&row.try_get::<String, _>(column)?).map_err(decode)
}

fn json_text<T: Serialize>(v: &T) -> Result<String, sqlx::Error> {
    serde_json::to_string(v).map_err(decode)
}

fn unsigned(row: &PgRow, column: &str) -> Result<u64, sqlx::Error> {
    u64::try_from(row.try_get::<i64, _>(column)?).map_err(decode)
}

fn signed(v: u64) -> Result<i64, sqlx::Error> {
    i64::try_from(v).map_err(decode)
}

/// `Err(RowNotFound)` when an update hit no instance.
fn found(rows: u64) -> Result<(), sqlx::Error> {
    if rows == 0 {
        Err(sqlx::Error::RowNotFound)
    } else {
        Ok(())
    }
}

/// Creates the instance and its account, or replaces the stored config.
/// Lifecycle, desired state, generation, kill state and the account's deposit
/// survive.
///
/// # Errors
/// On any SQL or encode error.
pub async fn register_instance(db: impl Into<Db>, cfg: &InstanceCfg, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let mut tx = db.into().begin().await?;
    let tiers: Vec<String> = cfg.fee_tier.iter().map(|(venue, tier)| format!("{venue}={tier}")).collect();
    terminal_store::upsert_account(&mut *tx, &account_id(&cfg.id), cfg.deposit, &tiers.join(",")).await?;
    sqlx::query(
        "INSERT INTO st_instances (id, strategy, config, params_hash, created_at, updated_at) \
         VALUES ($1, $2, $3::jsonb, $4, $5, $5) ON CONFLICT (id) DO UPDATE SET \
         strategy = EXCLUDED.strategy, config = EXCLUDED.config, params_hash = EXCLUDED.params_hash, updated_at = EXCLUDED.updated_at",
    )
    .bind(&cfg.id)
    .bind(&cfg.strategy)
    .bind(json_text(cfg)?)
    .bind(params_hash(&cfg.strategy, &cfg.params))
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

const INSTANCE_COLS: &str =
    "config::text AS config, params_hash, lifecycle, desired_state, generation, killed, kill_reason, created_at, updated_at";

fn kill_of(row: &PgRow, reason_column: &str) -> Result<Kill, sqlx::Error> {
    let reason: Option<String> = row.try_get(reason_column)?;
    Ok(row.try_get::<bool, _>("killed")?.then(|| reason.unwrap_or_default()))
}

fn row_to_instance(row: &PgRow) -> Result<InstanceRow, sqlx::Error> {
    Ok(InstanceRow {
        config: from_json(row, "config")?,
        params_hash: row.try_get("params_hash")?,
        lifecycle: text_enum(row, "lifecycle")?,
        desired: text_enum(row, "desired_state")?,
        generation: unsigned(row, "generation")?,
        kill: kill_of(row, "kill_reason")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// One instance.
///
/// # Errors
/// On any SQL or decode error.
pub async fn instance(pool: &PgPool, id: &str) -> Result<Option<InstanceRow>, sqlx::Error> {
    let q = format!("SELECT {INSTANCE_COLS} FROM st_instances WHERE id = $1");
    sqlx::query(&q).bind(id).fetch_optional(pool).await?.as_ref().map(row_to_instance).transpose()
}

/// All instances, by id.
///
/// # Errors
/// On any SQL or decode error.
pub async fn instances(pool: &PgPool) -> Result<Vec<InstanceRow>, sqlx::Error> {
    let q = format!("SELECT {INSTANCE_COLS} FROM st_instances ORDER BY id");
    sqlx::query(&q).fetch_all(pool).await?.iter().map(row_to_instance).collect()
}

/// # Errors
/// On any SQL error; `RowNotFound` for an unknown instance.
pub async fn set_lifecycle(db: impl PgExecutor<'_>, id: &str, lifecycle: Lifecycle, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let r = sqlx::query("UPDATE st_instances SET lifecycle = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(enum_text(&lifecycle))
        .bind(now)
        .execute(db)
        .await?;
    found(r.rows_affected())
}

/// # Errors
/// On any SQL error; `RowNotFound` for an unknown instance.
pub async fn set_desired(db: impl PgExecutor<'_>, id: &str, desired: DesiredState, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let r = sqlx::query("UPDATE st_instances SET desired_state = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(enum_text(&desired))
        .bind(now)
        .execute(db)
        .await?;
    found(r.rows_affected())
}

/// Turns the instance kill switch on (`Some(reason)`) or off.
///
/// # Errors
/// On any SQL error; `RowNotFound` for an unknown instance.
pub async fn set_kill(db: impl PgExecutor<'_>, id: &str, kill: Option<&str>, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let r = sqlx::query("UPDATE st_instances SET killed = $2, kill_reason = $3, updated_at = $4 WHERE id = $1")
        .bind(id)
        .bind(kill.is_some())
        .bind(kill)
        .bind(now)
        .execute(db)
        .await?;
    found(r.rows_affected())
}

/// Turns the global kill switch on (`Some(reason)`) or off.
///
/// # Errors
/// On any SQL error.
pub async fn set_host_kill(db: impl PgExecutor<'_>, kill: Option<&str>, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO st_host (killed, reason, updated_at) VALUES ($1, $2, $3) \
         ON CONFLICT (one) DO UPDATE SET killed = $1, reason = $2, updated_at = $3",
    )
    .bind(kill.is_some())
    .bind(kill)
    .bind(now)
    .execute(db)
    .await
    .map(|_| ())
}

/// The global kill switch.
///
/// # Errors
/// On any SQL error.
pub async fn host_kill(pool: &PgPool) -> Result<Kill, sqlx::Error> {
    let row = sqlx::query("SELECT killed, reason FROM st_host").fetch_optional(pool).await?;
    row.map_or(Ok(None), |r| kill_of(&r, "reason"))
}

/// The generation of a new start: atomic, never repeats.
///
/// # Errors
/// On any SQL error; `RowNotFound` for an unknown instance.
pub async fn bump_generation(db: impl PgExecutor<'_>, id: &str, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let row = sqlx::query("UPDATE st_instances SET generation = generation + 1, updated_at = $2 WHERE id = $1 RETURNING generation")
        .bind(id)
        .bind(now)
        .fetch_one(db)
        .await?;
    unsigned(&row, "generation")
}

/// Why a step's orders were not stored. None of them was.
#[derive(Debug)]
pub enum IntentError {
    /// These client ids exist already (or appear twice in the batch).
    ReusedClientId(Vec<String>),
    Db(sqlx::Error),
    /// The write-ahead journal took nothing (F3-30): unwritable, full or given
    /// up. No row exists for these orders.
    Journal(String),
}

impl fmt::Display for IntentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReusedClientId(ids) => write!(f, "client id already used: {}", ids.join(", ")),
            Self::Db(e) => write!(f, "database: {e}"),
            Self::Journal(e) => write!(f, "journal: {e}"),
        }
    }
}

impl std::error::Error for IntentError {}

impl From<sqlx::Error> for IntentError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e)
    }
}

/// Write-ahead of one step's orders in one transaction, one row per order in
/// `tm_orders` with status `pending`.
///
/// # Errors
/// [`IntentError`]; nothing is stored then. An error of the commit itself may
/// leave the rows behind: they stay `pending` until reconciled.
pub async fn write_intents(db: impl Into<Db>, account: &str, orders: &[OrderRequest], now: DateTime<Utc>) -> Result<(), IntentError> {
    if orders.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = orders.iter().map(|o| o.client_id.clone()).collect();
    let instruments: Vec<String> = orders.iter().map(|o| o.instrument.to_string()).collect();
    let sides: Vec<String> = orders.iter().map(|o| enum_text(&o.side)).collect();
    let requests = orders.iter().map(json_text).collect::<Result<Vec<_>, _>>()?;
    let mut tx = db.into().begin().await?;
    let inserted: Vec<String> = sqlx::query_scalar(
        "INSERT INTO tm_orders (account, client_id, instrument, side, request, status, created_at, updated_at) \
         SELECT $1, t.client_id, t.instrument, t.side, t.request::jsonb, 'pending', $6, $6 \
         FROM UNNEST($2::text[], $3::text[], $4::text[], $5::text[]) AS t(client_id, instrument, side, request) \
         ON CONFLICT (account, client_id) DO NOTHING RETURNING client_id",
    )
    .bind(account)
    .bind(&ids)
    .bind(&instruments)
    .bind(&sides)
    .bind(&requests)
    .bind(now)
    .fetch_all(&mut *tx)
    .await?;
    if inserted.len() < ids.len() {
        tx.rollback().await?;
        let mut new = inserted;
        let reused = ids.into_iter().filter(|id| new.iter().position(|n| n == id).map(|i| new.swap_remove(i)).is_none()).collect();
        return Err(IntentError::ReusedClientId(reused));
    }
    Ok(tx.commit().await?)
}

/// [`write_intents`] once more, or from the journal (F3-30): a row that is
/// there with the same request counts as stored, so an earlier attempt that did
/// commit is no error. Rows are inserted one statement, not all or none.
/// Returns the client ids this call added.
///
/// The journal of an instance that stood still for days holds orders that are
/// in the archive by now, stored at the same `now`: they count as stored too.
///
/// # Errors
/// [`IntentError::ReusedClientId`] for ids whose stored request differs; the
/// other rows are stored then. [`IntentError::Db`] on any SQL error.
pub async fn write_intents_again(
    db: impl Into<Db>,
    account: &str,
    orders: &[OrderRequest],
    now: DateTime<Utc>,
) -> Result<Vec<String>, IntentError> {
    if orders.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = orders.iter().map(|o| o.client_id.clone()).collect();
    let instruments: Vec<String> = orders.iter().map(|o| o.instrument.to_string()).collect();
    let sides: Vec<String> = orders.iter().map(|o| enum_text(&o.side)).collect();
    let requests = orders.iter().map(json_text).collect::<Result<Vec<_>, _>>()?;
    let mut tx = db.into().begin().await?;
    // No order is on its way to the archive while this looks into both tables.
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1)").bind(MOVE_LOCK).execute(&mut *tx).await?;
    let archive = all_orders(&mut *tx).await? == "tm_orders_all";
    let moved =
        if archive { "WHERE NOT EXISTS (SELECT FROM tm_orders_old o WHERE o.account = $1 AND o.created_at = $6 AND o.client_id = t.client_id)" } else { "" };
    let insert = format!(
        "INSERT INTO tm_orders (account, client_id, instrument, side, request, status, created_at, updated_at) \
         SELECT $1, t.client_id, t.instrument, t.side, t.request::jsonb, 'pending', $6, $6 \
         FROM UNNEST($2::text[], $3::text[], $4::text[], $5::text[]) AS t(client_id, instrument, side, request) {moved} \
         ON CONFLICT (account, client_id) DO NOTHING RETURNING client_id"
    );
    let inserted: Vec<String> = sqlx::query_scalar(&insert)
        .bind(account)
        .bind(&ids)
        .bind(&instruments)
        .bind(&sides)
        .bind(&requests)
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
    let there: Vec<&OrderRequest> = orders.iter().filter(|o| !inserted.contains(&o.client_id)).collect();
    if there.is_empty() {
        tx.commit().await?;
        return Ok(inserted);
    }
    let ids: Vec<&str> = there.iter().map(|o| o.client_id.as_str()).collect();
    let mut rows: Vec<(String, String)> =
        sqlx::query_as("SELECT client_id, request::text FROM tm_orders WHERE account = $1 AND client_id = ANY($2)")
            .bind(account)
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
    if archive {
        let old = "SELECT client_id, request::text FROM tm_orders_old WHERE account = $1 AND created_at = $3 AND client_id = ANY($2)";
        rows.extend(sqlx::query_as::<_, (String, String)>(old).bind(account).bind(&ids).bind(now).fetch_all(&mut *tx).await?);
    }
    tx.commit().await?;
    let same = |o: &OrderRequest| {
        rows.iter().any(|(id, text)| *id == o.client_id && serde_json::from_str::<OrderRequest>(text).is_ok_and(|r| r == *o))
    };
    let reused: Vec<String> = there.into_iter().filter(|o| !same(o)).map(|o| o.client_id.clone()).collect();
    if reused.is_empty() {
        Ok(inserted)
    } else {
        Err(IntentError::ReusedClientId(reused))
    }
}

/// Stores the daily window, its start equity included: the account in memory is
/// right, also when a restart had to change the start
/// ([`terminal_store::upsert_risk_day`] keeps the first one).
///
/// # Errors
/// On any SQL error.
pub async fn save_risk_day(db: impl PgExecutor<'_>, account: &str, d: &RiskDay) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO tm_risk_days (account, day, start_equity, locked_at, lock_reason) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (account, day) DO UPDATE SET start_equity = $3, locked_at = $4, lock_reason = $5",
    )
    .bind(account)
    .bind(d.day)
    .bind(d.start_equity)
    .bind(d.lock.as_ref().map(|l| l.at))
    .bind(d.lock.as_ref().map(|l| l.reason.as_str()))
    .execute(db)
    .await
    .map(|_| ())
}

/// State an instance goes on from; `data` is [`super::restore::Saved`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub generation: u64,
    pub ts: DateTime<Utc>,
    pub data: Value,
}

/// Replaces the snapshot, unless a newer generation wrote the stored one
/// (`false`).
///
/// # Errors
/// On any SQL or encode error.
pub async fn save_snapshot(db: impl PgExecutor<'_>, instance: &str, s: &Snapshot) -> Result<bool, sqlx::Error> {
    let r = sqlx::query(
        "INSERT INTO st_snapshots (instance, generation, ts, data) VALUES ($1, $2, $3, $4::jsonb) \
         ON CONFLICT (instance) DO UPDATE SET generation = EXCLUDED.generation, ts = EXCLUDED.ts, data = EXCLUDED.data \
         WHERE st_snapshots.generation <= EXCLUDED.generation",
    )
    .bind(instance)
    .bind(signed(s.generation)?)
    .bind(s.ts)
    .bind(json_text(&s.data)?)
    .execute(db)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// # Errors
/// On any SQL or decode error.
pub async fn load_snapshot(pool: &PgPool, instance: &str) -> Result<Option<Snapshot>, sqlx::Error> {
    let row = sqlx::query("SELECT generation, ts, data::text AS data FROM st_snapshots WHERE instance = $1")
        .bind(instance)
        .fetch_optional(pool)
        .await?;
    row.map(|r| Ok(Snapshot { generation: unsigned(&r, "generation")?, ts: r.try_get("ts")?, data: from_json(&r, "data")? }))
        .transpose()
}

/// One row of `st_events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRow {
    /// `None`: an event of the host itself.
    pub instance: Option<String>,
    pub generation: Option<u64>,
    pub ts: DateTime<Utc>,
    pub kind: String,
    pub detail: Value,
}

/// Appends to the event log.
///
/// # Errors
/// On any SQL or encode error.
pub async fn log_event(db: impl PgExecutor<'_>, e: &EventRow) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO st_events (instance, generation, ts, kind, detail) VALUES ($1, $2, $3, $4, $5::jsonb)")
        .bind(&e.instance)
        .bind(e.generation.map(signed).transpose()?)
        .bind(e.ts)
        .bind(&e.kind)
        .bind(json_text(&e.detail)?)
        .execute(db)
        .await
        .map(|_| ())
}

/// Latest events, newest first; `None` = of every instance and the host.
///
/// # Errors
/// On any SQL or decode error.
pub async fn events(pool: &PgPool, instance: Option<&str>, limit: i64) -> Result<Vec<EventRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT instance, generation, ts, kind, detail::text AS detail FROM st_events \
         WHERE $1::text IS NULL OR instance = $1 ORDER BY ts DESC, id DESC LIMIT $2",
    )
    .bind(instance)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|r| {
            let generation: Option<i64> = r.try_get("generation")?;
            Ok(EventRow {
                instance: r.try_get("instance")?,
                generation: generation.map(u64::try_from).transpose().map_err(decode)?,
                ts: r.try_get("ts")?,
                kind: r.try_get("kind")?,
                detail: from_json(r, "detail")?,
            })
        })
        .collect()
}

/// One point of the equity curve, quote units, totals since the start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquityPoint {
    pub ts: DateTime<Utc>,
    pub equity: Decimal,
    pub realized: Decimal,
    pub unrealized: Decimal,
    pub fees: Decimal,
    pub funding: Decimal,
    /// With the retail fee tier (ADR-P4), once computed.
    pub equity_retail: Option<Decimal>,
    /// Anything else the stats want to keep.
    pub detail: Value,
}

/// Stores the point of its minute; a later point of the same minute wins.
///
/// # Errors
/// On any SQL or encode error.
pub async fn save_equity(db: impl PgExecutor<'_>, instance: &str, p: &EquityPoint) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO st_equity (instance, ts, equity, realized, unrealized, fees, funding, equity_retail, detail) \
         VALUES ($1, date_trunc('minute', $2::timestamptz), $3, $4, $5, $6, $7, $8, $9::jsonb) \
         ON CONFLICT (instance, ts) DO UPDATE SET equity = $3, realized = $4, unrealized = $5, fees = $6, funding = $7, \
         equity_retail = $8, detail = $9::jsonb",
    )
    .bind(instance)
    .bind(p.ts)
    .bind(p.equity)
    .bind(p.realized)
    .bind(p.unrealized)
    .bind(p.fees)
    .bind(p.funding)
    .bind(p.equity_retail)
    .bind(json_text(&p.detail)?)
    .execute(db)
    .await
    .map(|_| ())
}

/// Points since `from`, oldest first; the newest `limit` of them.
///
/// # Errors
/// On any SQL or decode error.
pub async fn equity(pool: &PgPool, instance: &str, from: DateTime<Utc>, limit: i64) -> Result<Vec<EquityPoint>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT ts, equity, realized, unrealized, fees, funding, equity_retail, detail::text AS detail FROM st_equity \
         WHERE instance = $1 AND ts >= $2 ORDER BY ts DESC LIMIT $3",
    )
    .bind(instance)
    .bind(from)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .rev()
        .map(|r| {
            Ok(EquityPoint {
                ts: r.try_get("ts")?,
                equity: r.try_get("equity")?,
                realized: r.try_get("realized")?,
                unrealized: r.try_get("unrealized")?,
                fees: r.try_get("fees")?,
                funding: r.try_get("funding")?,
                equity_retail: r.try_get("equity_retail")?,
                detail: from_json(r, "detail")?,
            })
        })
        .collect()
}

/// Mid move after one passive fill at one horizon, positive = good for us.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Markout {
    pub client_id: String,
    /// Fills of one order, counted from 0.
    pub fill_no: u32,
    pub horizon_s: u32,
    pub instrument: String,
    pub side: String,
    pub price: Decimal,
    pub qty: Decimal,
    pub mid: Decimal,
    pub markout_bps: Decimal,
    pub fill_ts: DateTime<Utc>,
}

/// Stores one markout; the same fill and horizon again is a no-op.
///
/// # Errors
/// On any SQL or range error.
pub async fn save_markout(db: impl PgExecutor<'_>, instance: &str, m: &Markout) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO st_markouts (instance, client_id, fill_no, horizon_s, instrument, side, price, qty, mid, markout_bps, fill_ts) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) ON CONFLICT (instance, client_id, fill_no, horizon_s) DO NOTHING",
    )
    .bind(instance)
    .bind(&m.client_id)
    .bind(i32::try_from(m.fill_no).map_err(decode)?)
    .bind(i32::try_from(m.horizon_s).map_err(decode)?)
    .bind(&m.instrument)
    .bind(&m.side)
    .bind(m.price)
    .bind(m.qty)
    .bind(m.mid)
    .bind(m.markout_bps)
    .bind(m.fill_ts)
    .execute(db)
    .await
    .map(|_| ())
}

/// Markouts of fills since `from`, newest first.
///
/// # Errors
/// On any SQL or decode error.
pub async fn markouts(pool: &PgPool, instance: &str, from: DateTime<Utc>, limit: i64) -> Result<Vec<Markout>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT client_id, fill_no, horizon_s, instrument, side, price, qty, mid, markout_bps, fill_ts FROM st_markouts \
         WHERE instance = $1 AND fill_ts >= $2 ORDER BY fill_ts DESC, client_id, fill_no, horizon_s LIMIT $3",
    )
    .bind(instance)
    .bind(from)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let number = |r: &PgRow, c: &str| u32::try_from(r.try_get::<i32, _>(c)?).map_err(decode);
    rows.iter()
        .map(|r| {
            Ok(Markout {
                client_id: r.try_get("client_id")?,
                fill_no: number(r, "fill_no")?,
                horizon_s: number(r, "horizon_s")?,
                instrument: r.try_get("instrument")?,
                side: r.try_get("side")?,
                price: r.try_get("price")?,
                qty: r.try_get("qty")?,
                mid: r.try_get("mid")?,
                markout_bps: r.try_get("markout_bps")?,
                fill_ts: r.try_get("fill_ts")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::testkit::{btc, cfg};
    use crate::platform::terminal::account::LockInfo;
    use chrono::{Duration, DurationRound};
    use rust_decimal_macros::dec;
    use serde_json::json;
    use shared_core::market::{OrderKind, OrderStatus, Position, Tif};
    use shared_core::types::Side;
    use tokio::sync::OnceCell;

    #[test]
    fn should_hash_params_independently_of_key_order_only() {
        let map = |text: &str| serde_json::from_str::<Map<String, Value>>(text).unwrap();
        let base = params_hash("grid", &map(r#"{"a":1,"b":{"c":"2","d":[1,2]}}"#));
        assert_eq!(base.len(), 16);
        assert_eq!(params_hash("grid", &map(r#"{"b":{"d":[1,2],"c":"2"},"a":1}"#)), base);
        assert_ne!(params_hash("probe", &map(r#"{"a":1,"b":{"c":"2","d":[1,2]}}"#)), base);
        for other in [r#"{"a":2,"b":{"c":"2","d":[1,2]}}"#, r#"{"a":1,"b":{"c":2,"d":[1,2]}}"#, r#"{"a":1,"b":{"c":"2","d":[2,1]}}"#] {
            assert_ne!(params_hash("grid", &map(other)), base, "{other}");
        }
    }

    /// Scratch database only: `ST_TEST_DATABASE_URL=postgres://...`.
    async fn pool() -> PgPool {
        static SCHEMA_APPLIED: OnceCell<()> = OnceCell::const_new();
        let url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        // Parallel tests would race in CREATE TABLE; applied twice to prove idempotency.
        SCHEMA_APPLIED
            .get_or_init(|| async {
                ensure_schema(&pool).await.unwrap();
                ensure_schema(&pool).await.unwrap();
            })
            .await;
        pool
    }

    /// A fresh instance config per test run.
    fn unique_cfg() -> InstanceCfg {
        let mut c = cfg(0);
        c.id = format!("t-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        c
    }

    fn now() -> DateTime<Utc> {
        // Postgres keeps microseconds.
        Utc::now().duration_trunc(Duration::microseconds(1)).unwrap()
    }

    fn order(client_id: &str) -> OrderRequest {
        OrderRequest {
            client_id: client_id.into(),
            instrument: btc(),
            side: Side::Buy,
            qty: dec!(0.5),
            kind: OrderKind::Limit { price: dec!(99.5) },
            tif: Tif::Gtc,
            reduce_only: false,
        }
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn should_keep_state_across_a_new_registration() {
        let pool = pool().await;
        let mut c = unique_cfg();
        let t0 = now();
        assert!(instance(&pool, &c.id).await.unwrap().is_none());
        assert!(matches!(bump_generation(&pool, &c.id, t0).await, Err(sqlx::Error::RowNotFound)));
        assert!(matches!(set_kill(&pool, &c.id, Some("x"), t0).await, Err(sqlx::Error::RowNotFound)));

        register_instance(&pool, &c, t0).await.unwrap();
        let row = instance(&pool, &c.id).await.unwrap().unwrap();
        assert_eq!(row.config, c);
        assert_eq!((row.lifecycle, row.desired, row.generation, row.kill), (Lifecycle::Candidate, DesiredState::Stopped, 0, None));

        set_lifecycle(&pool, &c.id, Lifecycle::Paper, t0).await.unwrap();
        set_desired(&pool, &c.id, DesiredState::Running, t0).await.unwrap();
        set_kill(&pool, &c.id, Some("drawdown"), t0).await.unwrap();
        // Two starts at once never share a generation.
        let (a, b) = tokio::join!(bump_generation(&pool, &c.id, t0), bump_generation(&pool, &c.id, t0));
        let mut both = [a.unwrap(), b.unwrap()];
        both.sort_unstable();
        assert_eq!(both, [1, 2]);

        c.params.insert("every_s".into(), json!(7));
        let t1 = t0 + Duration::seconds(1);
        register_instance(&pool, &c, t1).await.unwrap();
        let row = instance(&pool, &c.id).await.unwrap().unwrap();
        assert_eq!(row.params_hash, params_hash(&c.strategy, &c.params));
        assert_eq!(row.config, c);
        assert_eq!((row.lifecycle, row.desired, row.generation), (Lifecycle::Paper, DesiredState::Running, 2));
        assert_eq!(row.kill.as_deref(), Some("drawdown"), "a restart never clears a kill");
        assert_eq!((row.created_at, row.updated_at), (t0, t1));
        set_kill(&pool, &c.id, None, t1).await.unwrap();
        assert!(instances(&pool).await.unwrap().iter().any(|r| r.config.id == c.id && r.kill.is_none()));
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn should_write_intents_ahead_all_or_nothing_and_refuse_a_reused_client_id() {
        let pool = pool().await;
        let c = unique_cfg();
        let account = account_id(&c.id);
        let t0 = now();
        register_instance(&pool, &c, t0).await.unwrap();

        write_intents(&pool, &account, &[], t0).await.unwrap();
        write_intents(&pool, &account, &[order("a"), order("b")], t0).await.unwrap();
        let stored = terminal_store::get_order(&pool, &account, "b").await.unwrap().unwrap();
        assert_eq!((stored.view.req, stored.view.status), (order("b"), OrderStatus::Pending));

        for (batch, reused) in [(["c", "a"], "a"), (["d", "d"], "d")] {
            let err = write_intents(&pool, &account, &batch.map(order), t0).await.unwrap_err();
            assert!(matches!(&err, IntentError::ReusedClientId(ids) if ids == &[reused]), "{err}");
        }
        for id in ["c", "d"] {
            assert!(terminal_store::get_order(&pool, &account, id).await.unwrap().is_none(), "{id}: the batch is all or nothing");
        }
        // The same client id in another account is another order.
        write_intents(&pool, &account_id(&unique_cfg().id), &[order("a")], t0).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn should_not_touch_terminal_accounts() {
        let pool = pool().await;
        let c = unique_cfg();
        let t0 = now();
        // A manual account with the instance's name, without the `st:` prefix.
        let manual = c.id.clone();
        terminal_store::upsert_account(&pool, &manual, dec!(500), "vip").await.unwrap();
        assert!(terminal_store::insert_order(&pool, &manual, &order("a"), t0).await.unwrap());
        let position = Position { qty: dec!(2), avg_entry: dec!(100), ..Position::flat(btc(), dec!(1)) };
        terminal_store::save_positions(&pool, &manual, &[position], t0).await.unwrap();
        let day = RiskDay { day: t0.date_naive(), start_equity: dec!(500), lock: Some(LockInfo { at: t0, reason: "r".into(), until: t0 }) };
        terminal_store::upsert_risk_day(&pool, &manual, &day).await.unwrap();
        let dump = || async {
            let mut out = Vec::new();
            for (table, key) in [("tm_accounts", "id"), ("tm_orders", "account"), ("tm_positions", "account"), ("tm_risk_days", "account")] {
                let q = format!("SELECT to_jsonb(t)::text FROM {table} t WHERE {key} = $1 ORDER BY 1");
                out.push(sqlx::query_scalar::<_, String>(&q).bind(&manual).fetch_all(&pool).await.unwrap());
            }
            out
        };
        let before = dump().await;
        assert!(before.iter().all(|rows| rows.len() == 1));

        ensure_schema(&pool).await.unwrap();
        register_instance(&pool, &c, t0).await.unwrap();
        write_intents(&pool, &account_id(&c.id), &[order("a"), order("b")], t0).await.unwrap();
        assert_eq!(dump().await, before);
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn should_read_back_snapshots_events_equity_markouts_and_the_host_kill() {
        let pool = pool().await;
        let id = unique_cfg().id;
        let t0 = now();

        assert!(load_snapshot(&pool, &id).await.unwrap().is_none());
        let new = Snapshot { generation: 2, ts: t0, data: json!({ "n": 1, "px": "100.10" }) };
        assert!(save_snapshot(&pool, &id, &new).await.unwrap());
        let old = Snapshot { generation: 1, data: json!({}), ..new.clone() };
        assert!(!save_snapshot(&pool, &id, &old).await.unwrap(), "an old generation never overwrites");
        assert_eq!(load_snapshot(&pool, &id).await.unwrap(), Some(new.clone()));
        let next = Snapshot { data: json!({ "n": 2 }), ..new };
        assert!(save_snapshot(&pool, &id, &next).await.unwrap());
        assert_eq!(load_snapshot(&pool, &id).await.unwrap(), Some(next));

        let first = EventRow { instance: Some(id.clone()), generation: Some(2), ts: t0, kind: "start".into(), detail: json!({}) };
        let second = EventRow { ts: t0 + Duration::seconds(1), kind: "kill".into(), detail: json!({ "why": "test" }), ..first.clone() };
        let host = EventRow { instance: None, generation: None, ..first.clone() };
        for e in [&first, &second, &host] {
            log_event(&pool, e).await.unwrap();
        }
        assert_eq!(events(&pool, Some(&id), 10).await.unwrap(), [second.clone(), first]);
        assert_eq!(events(&pool, Some(&id), 1).await.unwrap(), [second]);
        assert!(events(&pool, None, 1000).await.unwrap().contains(&host));

        let minute = t0.duration_trunc(Duration::minutes(1)).unwrap();
        let point = |ts, equity| EquityPoint {
            ts,
            equity,
            realized: dec!(1),
            unrealized: dec!(-2),
            fees: dec!(0.3),
            funding: dec!(0),
            equity_retail: None,
            detail: json!({}),
        };
        save_equity(&pool, &id, &point(minute + Duration::seconds(1), dec!(10000))).await.unwrap();
        save_equity(&pool, &id, &point(minute + Duration::seconds(59), dec!(10001))).await.unwrap();
        let later = EquityPoint { equity_retail: Some(dec!(9999.5)), ..point(minute + Duration::minutes(1), dec!(10002)) };
        save_equity(&pool, &id, &later).await.unwrap();
        assert_eq!(equity(&pool, &id, minute, 10).await.unwrap(), [point(minute, dec!(10001)), later.clone()]);
        assert_eq!(equity(&pool, &id, minute, 1).await.unwrap(), [later]);

        let markout = Markout {
            client_id: "probe-2-1".into(),
            fill_no: 0,
            horizon_s: 5,
            instrument: btc().to_string(),
            side: "BUY".into(),
            price: dec!(100),
            qty: dec!(0.5),
            mid: dec!(100.2),
            markout_bps: dec!(20),
            fill_ts: t0,
        };
        let thirty = Markout { horizon_s: 30, ..markout.clone() };
        for m in [&markout, &thirty, &Markout { mid: dec!(1), ..markout.clone() }] {
            save_markout(&pool, &id, m).await.unwrap();
        }
        assert_eq!(markouts(&pool, &id, t0, 10).await.unwrap(), [markout, thirty]);

        // The only test of the single global row.
        set_host_kill(&pool, Some("kill file"), t0).await.unwrap();
        assert_eq!(host_kill(&pool).await.unwrap().as_deref(), Some("kill file"));
        set_host_kill(&pool, None, t0).await.unwrap();
        assert_eq!(host_kill(&pool).await.unwrap(), None);
    }
}
