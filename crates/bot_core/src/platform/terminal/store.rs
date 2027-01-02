//! Persistence of the manual terminal (migration 022, `tm_*`).
//!
//! Write-ahead rule (G3): an order row with its client id is inserted BEFORE
//! the order reaches the paper engine; a second insert of the same client id
//! is a no-op and the caller returns the stored order (idempotent replay).
//! JSON goes through text casts (the workspace sqlx has no `json` feature).

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::market::{ExecEvent, ExecKind, InstrumentId, OrderRequest, OrderStatus, OrderView, Position};
use sqlx::{PgConnection, PgExecutor, PgPool, Row};

use super::account::{LockInfo, RiskDay};
use super::alerts::{Alert, Fired};

/// Same files the sqlx migrator embeds for `mm_bot` (idempotent, see their headers).
const SCHEMA: [&str; 2] = [
    include_str!("../../../../../migrations/20260101000022_terminal.up.sql"),
    include_str!("../../../../../migrations/20260101000034_terminal_alerts.up.sql"),
];

/// Applies the terminal schema (idempotent).
///
/// # Errors
/// On any SQL error.
pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    for sql in SCHEMA {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    Ok(())
}

/// The schema for database tests, applied once: `CREATE TABLE IF NOT EXISTS`
/// from two connections at a time fails on an empty database.
#[cfg(test)]
pub(super) async fn test_schema(pool: &PgPool) {
    static APPLIED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    APPLIED.get_or_init(|| async { ensure_schema(pool).await.unwrap() }).await;
}

fn enum_text<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|j| j.as_str().map(str::to_owned)).unwrap_or_default()
}

fn json_text<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "{}".into())
}

/// Creates the account row if missing.
///
/// # Errors
/// On any SQL error.
pub async fn upsert_account(db: impl PgExecutor<'_>, id: &str, deposit: Decimal, fee_tier: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO tm_accounts (id, deposit, fee_tier) VALUES ($1, $2, $3) ON CONFLICT (id) DO UPDATE SET fee_tier = $3")
        .bind(id)
        .bind(deposit)
        .bind(fee_tier)
        .execute(db)
        .await
        .map(|_| ())
}

/// Write-ahead insert of a new order. `false` when the client id exists.
///
/// # Errors
/// On any SQL error.
pub async fn insert_order(pool: &PgPool, account: &str, req: &OrderRequest, now: DateTime<Utc>) -> Result<bool, sqlx::Error> {
    insert_order_with_stop(pool, account, req, None, now).await
}

/// [`insert_order`] with the price of the stop the position gets once the order
/// fills (TERM-01). It is kept next to the request, as key `stop`.
///
/// # Errors
/// On any SQL error.
pub async fn insert_order_with_stop(
    pool: &PgPool,
    account: &str,
    req: &OrderRequest,
    stop: Option<Decimal>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let request = match stop {
        None => json_text(req),
        Some(stop) => json_text(&WithStop { req, stop }),
    };
    let r = sqlx::query(
        "INSERT INTO tm_orders (account, client_id, instrument, side, request, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5::jsonb, 'pending', $6, $6) ON CONFLICT (account, client_id) DO NOTHING",
    )
    .bind(account)
    .bind(&req.client_id)
    .bind(req.instrument.to_string())
    .bind(enum_text(&req.side))
    .bind(request)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

#[derive(Serialize)]
struct WithStop<'a> {
    #[serde(flatten)]
    req: &'a OrderRequest,
    stop: Decimal,
}

#[derive(Deserialize)]
struct BesideRequest {
    stop: Option<Decimal>,
    /// Written by [`record_on`] once a stop-limit order is triggered.
    #[serde(default)]
    triggered: bool,
}

/// A stored order with the last reason (reject / cancel).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredOrder {
    #[serde(flatten)]
    pub view: OrderView,
    pub reason: Option<String>,
    /// Stop price the order brought along (TERM-01).
    #[serde(default)]
    pub stop: Option<Decimal>,
}

fn row_to_order(row: &sqlx::postgres::PgRow) -> Result<StoredOrder, sqlx::Error> {
    let text: String = row.try_get("request")?;
    let req: OrderRequest = serde_json::from_str(&text).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    let BesideRequest { stop, triggered } = serde_json::from_str(&text).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    let status: String = row.try_get("status")?;
    let status: OrderStatus =
        serde_json::from_value(serde_json::Value::String(status)).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    Ok(StoredOrder {
        view: OrderView {
            req,
            status,
            filled_qty: row.try_get("filled_qty")?,
            avg_price: row.try_get("avg_price")?,
            queue_ahead: None,
            triggered,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        },
        reason: row.try_get("reason")?,
        stop,
    })
}

const ORDER_COLS: &str = "request::text AS request, status, filled_qty, avg_price, reason, created_at, updated_at";

/// One stored order.
///
/// # Errors
/// On any SQL or decode error.
pub async fn get_order(pool: &PgPool, account: &str, client_id: &str) -> Result<Option<StoredOrder>, sqlx::Error> {
    let q = format!("SELECT {ORDER_COLS} FROM tm_orders WHERE account = $1 AND client_id = $2");
    sqlx::query(&q).bind(account).bind(client_id).fetch_optional(pool).await?.as_ref().map(row_to_order).transpose()
}

/// Latest orders, newest first.
///
/// # Errors
/// On any SQL or decode error.
pub async fn recent_orders(pool: &PgPool, account: &str, limit: i64) -> Result<Vec<StoredOrder>, sqlx::Error> {
    let q = format!("SELECT {ORDER_COLS} FROM tm_orders WHERE account = $1 ORDER BY created_at DESC LIMIT $2");
    sqlx::query(&q).bind(account).bind(limit).fetch_all(pool).await?.iter().map(row_to_order).collect()
}

/// Marks a write-ahead order as refused by the risk gate.
///
/// # Errors
/// On any SQL error.
pub async fn record_reject(pool: &PgPool, account: &str, client_id: &str, reason: &str, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    record_reject_on(&mut *pool.acquire().await?, account, client_id, reason, now).await
}

/// [`record_reject`] on a connection, or in a transaction, of the caller.
///
/// # Errors
/// On any SQL error.
pub async fn record_reject_on(
    conn: &mut PgConnection,
    account: &str,
    client_id: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tm_orders SET status = 'rejected', reason = $3, updated_at = $4 WHERE account = $1 AND client_id = $2")
        .bind(account)
        .bind(client_id)
        .bind(reason)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    log_event(conn, account, now, "risk_reject", Some(client_id), &serde_json::json!({ "reason": reason })).await
}

/// Appends to the event log.
///
/// # Errors
/// On any SQL error.
pub async fn log_event(
    db: impl PgExecutor<'_>,
    account: &str,
    ts: DateTime<Utc>,
    kind: &str,
    client_id: Option<&str>,
    detail: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO tm_events (account, ts, kind, client_id, detail) VALUES ($1, $2, $3, $4, $5::jsonb)")
        .bind(account)
        .bind(ts)
        .bind(kind)
        .bind(client_id)
        .bind(detail.to_string())
        .execute(db)
        .await
        .map(|_| ())
}

/// Persists engine events (event log, fills, reasons) plus the current views of
/// the touched orders and positions, in one transaction.
///
/// # Errors
/// On any SQL error.
pub async fn record(
    pool: &PgPool,
    account: &str,
    events: &[ExecEvent],
    orders: &[OrderView],
    positions: &[Position],
) -> Result<(), sqlx::Error> {
    if events.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    record_on(&mut tx, account, events, orders, positions).await?;
    tx.commit().await
}

/// [`record`] of the manual account: with the protecting stops that are new or
/// changed (TERM-01), so that a fill and the stop of its position are stored
/// together or not at all.
///
/// # Errors
/// On any SQL error.
pub async fn record_with_stops(
    pool: &PgPool,
    account: &str,
    events: &[ExecEvent],
    orders: &[OrderView],
    positions: &[Position],
    stops: &[OrderView],
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for s in stops {
        sqlx::query(
            "INSERT INTO tm_orders (account, client_id, instrument, side, request, status, filled_qty, avg_price, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5::jsonb, $6, $7, $8, $9, $10) ON CONFLICT (account, client_id) DO UPDATE SET \
             request = EXCLUDED.request, status = EXCLUDED.status, filled_qty = EXCLUDED.filled_qty, \
             avg_price = EXCLUDED.avg_price, updated_at = EXCLUDED.updated_at",
        )
        .bind(account)
        .bind(&s.req.client_id)
        .bind(s.req.instrument.to_string())
        .bind(enum_text(&s.req.side))
        .bind(json_text(&s.req))
        .bind(enum_text(&s.status))
        .bind(s.filled_qty)
        .bind(s.avg_price)
        .bind(s.created_at)
        .bind(s.updated_at)
        .execute(&mut *tx)
        .await?;
    }
    record_on(&mut tx, account, events, orders, positions).await?;
    tx.commit().await
}

/// [`record`] in the transaction of the caller, who commits it.
///
/// # Errors
/// On any SQL error.
pub async fn record_on(
    tx: &mut PgConnection,
    account: &str,
    events: &[ExecEvent],
    orders: &[OrderView],
    positions: &[Position],
) -> Result<(), sqlx::Error> {
    for ev in events {
        let kind = match &ev.kind {
            ExecKind::Ack => "ack",
            ExecKind::Reject { .. } => "reject",
            ExecKind::Fill(_) => "fill",
            ExecKind::Cancelled { .. } => "cancelled",
            ExecKind::Triggered { .. } => "triggered",
        };
        sqlx::query("INSERT INTO tm_events (account, ts, kind, client_id, detail) VALUES ($1, $2, $3, $4, $5::jsonb)")
            .bind(account)
            .bind(ev.ts)
            .bind(kind)
            .bind(&ev.client_id)
            .bind(json_text(ev))
            .execute(&mut *tx)
            .await?;
        if let ExecKind::Fill(f) = &ev.kind {
            sqlx::query(
                "INSERT INTO tm_fills (account, client_id, instrument, side, price, qty, role, fee, ts) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(account)
            .bind(&ev.client_id)
            .bind(ev.instrument.to_string())
            .bind(enum_text(&ev.side))
            .bind(f.price)
            .bind(f.qty)
            .bind(enum_text(&f.role))
            .bind(f.fee)
            .bind(ev.ts)
            .execute(&mut *tx)
            .await?;
        }
        let reason = match &ev.kind {
            ExecKind::Reject { reason } | ExecKind::Cancelled { reason } => Some(reason.as_str()),
            _ => None,
        };
        if let Some(r) = reason {
            sqlx::query("UPDATE tm_orders SET reason = $3 WHERE account = $1 AND client_id = $2")
                .bind(account)
                .bind(&ev.client_id)
                .bind(r)
                .execute(&mut *tx)
                .await?;
        }
    }
    for v in orders {
        sqlx::query(
            "UPDATE tm_orders SET status = $3, filled_qty = $4, avg_price = $5, updated_at = $6, \
             request = CASE WHEN $7 THEN request || '{\"triggered\": true}'::jsonb ELSE request END \
             WHERE account = $1 AND client_id = $2",
        )
        .bind(account)
        .bind(&v.req.client_id)
        .bind(enum_text(&v.status))
        .bind(v.filled_qty)
        .bind(v.avg_price)
        .bind(v.updated_at)
        .bind(v.triggered)
        .execute(&mut *tx)
        .await?;
    }
    let ts = events.last().map_or_else(Utc::now, |e| e.ts);
    for p in positions {
        upsert_position(tx, account, p, ts).await?;
    }
    Ok(())
}

async fn upsert_position(tx: &mut PgConnection, account: &str, p: &Position, ts: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO tm_positions (account, instrument, qty, avg_entry, realized, fees, funding, contract_size, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (account, instrument) DO UPDATE SET \
         qty = $3, avg_entry = $4, realized = $5, fees = $6, funding = $7, contract_size = $8, updated_at = $9",
    )
    .bind(account)
    .bind(p.instrument.to_string())
    .bind(p.qty)
    .bind(p.avg_entry)
    .bind(p.realized)
    .bind(p.fees)
    .bind(p.funding)
    .bind(p.contract_size)
    .bind(ts)
    .execute(tx)
    .await
    .map(|_| ())
}

/// Persists every position (funding accrual changes them without a fill).
///
/// # Errors
/// On any SQL error.
pub async fn save_positions(pool: &PgPool, account: &str, positions: &[Position], ts: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for p in positions {
        upsert_position(&mut tx, account, p, ts).await?;
    }
    tx.commit().await
}

/// Persists the daily window.
///
/// # Errors
/// On any SQL error.
pub async fn upsert_risk_day(db: impl PgExecutor<'_>, account: &str, d: &RiskDay) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO tm_risk_days (account, day, start_equity, locked_at, lock_reason) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (account, day) DO UPDATE SET locked_at = $4, lock_reason = $5",
    )
    .bind(account)
    .bind(d.day)
    .bind(d.start_equity)
    .bind(d.lock.as_ref().map(|l| l.at))
    .bind(d.lock.as_ref().map(|l| l.reason.clone()))
    .execute(db)
    .await
    .map(|_| ())
}

/// State to rebuild the account after a restart.
#[derive(Debug, Default)]
pub struct Restored {
    pub positions: Vec<Position>,
    /// Orders that were resting or pending (market orders excluded by the engine).
    pub open_orders: Vec<OrderView>,
    /// Stop prices the open orders brought along, by client id (TERM-01).
    pub stops: BTreeMap<String, Decimal>,
    pub day: Option<RiskDay>,
}

/// Loads positions, open orders and today's risk window.
///
/// # Errors
/// On any SQL or decode error.
pub async fn load(pool: &PgPool, account: &str, today: NaiveDate) -> Result<Restored, sqlx::Error> {
    let mut out = Restored::default();
    let rows = sqlx::query(
        "SELECT instrument, qty, avg_entry, realized, fees, funding, contract_size FROM tm_positions WHERE account = $1",
    )
    .bind(account)
    .fetch_all(pool)
    .await?;
    for r in rows {
        let inst: String = r.try_get("instrument")?;
        let Ok(instrument) = inst.parse::<InstrumentId>() else { continue };
        out.positions.push(Position {
            instrument,
            qty: r.try_get("qty")?,
            avg_entry: r.try_get("avg_entry")?,
            realized: r.try_get("realized")?,
            fees: r.try_get("fees")?,
            funding: r.try_get("funding")?,
            contract_size: r.try_get("contract_size")?,
        });
    }
    let q = format!(
        "SELECT {ORDER_COLS} FROM tm_orders WHERE account = $1 AND status IN ('pending', 'open', 'partially_filled') ORDER BY created_at"
    );
    for r in sqlx::query(&q).bind(account).fetch_all(pool).await? {
        let o = row_to_order(&r)?;
        if let Some(stop) = o.stop {
            out.stops.insert(o.view.req.client_id.clone(), stop);
        }
        out.open_orders.push(o.view);
    }
    let day = sqlx::query("SELECT start_equity, locked_at, lock_reason FROM tm_risk_days WHERE account = $1 AND day = $2")
        .bind(account)
        .bind(today)
        .fetch_optional(pool)
        .await?;
    if let Some(r) = day {
        let at: Option<DateTime<Utc>> = r.try_get("locked_at")?;
        let reason: Option<String> = r.try_get("lock_reason")?;
        let until = (today + chrono::Days::new(1)).and_hms_opt(0, 0, 0).map(|d| d.and_utc());
        out.day = Some(RiskDay {
            day: today,
            start_equity: r.try_get("start_equity")?,
            lock: at.zip(until).map(|(at, until)| LockInfo { at, reason: reason.unwrap_or_default(), until }),
        });
    }
    Ok(out)
}

/// A stored fill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillRow {
    pub client_id: String,
    pub instrument: String,
    pub side: String,
    pub price: Decimal,
    pub qty: Decimal,
    pub role: String,
    pub fee: Decimal,
    pub ts: DateTime<Utc>,
}

/// Fills since `from`, newest first.
///
/// # Errors
/// On any SQL error.
pub async fn fills(pool: &PgPool, account: &str, from: DateTime<Utc>, limit: i64) -> Result<Vec<FillRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT client_id, instrument, side, price, qty, role, fee, ts FROM tm_fills \
         WHERE account = $1 AND ts >= $2 ORDER BY ts DESC, id DESC LIMIT $3",
    )
    .bind(account)
    .bind(from)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(fill_row).collect()
}

fn fill_row(r: &sqlx::postgres::PgRow) -> Result<FillRow, sqlx::Error> {
    Ok(FillRow {
        client_id: r.try_get("client_id")?,
        instrument: r.try_get("instrument")?,
        side: r.try_get("side")?,
        price: r.try_get("price")?,
        qty: r.try_get("qty")?,
        role: r.try_get("role")?,
        fee: r.try_get("fee")?,
        ts: r.try_get("ts")?,
    })
}

/// Instruments with a non-zero signed position (buys minus sells) over the fills before `before`.
///
/// # Errors
/// On any SQL error.
pub async fn open_before(pool: &PgPool, account: &str, before: DateTime<Utc>) -> Result<Vec<String>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT instrument FROM tm_fills WHERE account = $1 AND ts < $2 GROUP BY instrument \
         HAVING SUM(CASE WHEN lower(side) = 'buy' THEN qty ELSE -qty END) <> 0",
    )
    .bind(account)
    .bind(before)
    .fetch_all(pool)
    .await?;
    rows.iter().map(|r| r.try_get("instrument")).collect()
}

/// Fills of `instruments` before `before`, newest first.
///
/// # Errors
/// On any SQL error.
pub async fn fills_before(pool: &PgPool, account: &str, instruments: &[String], before: DateTime<Utc>, limit: i64) -> Result<Vec<FillRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT client_id, instrument, side, price, qty, role, fee, ts FROM tm_fills \
         WHERE account = $1 AND ts < $2 AND instrument = ANY($3) ORDER BY ts DESC, id DESC LIMIT $4",
    )
    .bind(account)
    .bind(before)
    .bind(instruments)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(fill_row).collect()
}

/// Stores an alert (TERM-04), new or changed.
///
/// # Errors
/// On any SQL error.
pub async fn save_alert(pool: &PgPool, account: &str, a: &Alert) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO tm_alerts (account, id, symbol, rule, note, seen, created_at, armed_at, fired_at, fired_price, fired_text, while_down) \
         VALUES ($1, $2, $3, $4::jsonb, $5, $6::jsonb, $7, $8, $9, $10, $11, $12) ON CONFLICT (account, id) DO UPDATE SET \
         seen = EXCLUDED.seen, armed_at = EXCLUDED.armed_at, fired_at = EXCLUDED.fired_at, fired_price = EXCLUDED.fired_price, \
         fired_text = EXCLUDED.fired_text, while_down = EXCLUDED.while_down",
    )
    .bind(account)
    .bind(&a.id)
    .bind(&a.symbol)
    .bind(json_text(&a.rule))
    .bind(&a.note)
    .bind(json_text(&a.seen))
    .bind(a.created_at)
    .bind(a.armed_at)
    .bind(a.fired.as_ref().map(|f| f.at))
    .bind(a.fired.as_ref().map(|f| f.price))
    .bind(a.fired.as_ref().map(|f| f.text.as_str()))
    .bind(a.fired.as_ref().is_some_and(|f| f.while_down))
    .execute(pool)
    .await
    .map(|_| ())
}

/// Deletes an alert.
///
/// # Errors
/// On any SQL error.
pub async fn delete_alert(pool: &PgPool, account: &str, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM tm_alerts WHERE account = $1 AND id = $2").bind(account).bind(id).execute(pool).await.map(|_| ())
}

fn alert_row(r: &sqlx::postgres::PgRow) -> Result<Alert, sqlx::Error> {
    let json = |e: serde_json::Error| sqlx::Error::Decode(Box::new(e));
    let (rule, seen): (String, String) = (r.try_get("rule")?, r.try_get("seen")?);
    let fired = match r.try_get::<Option<DateTime<Utc>>, _>("fired_at")? {
        None => None,
        Some(at) => Some(Fired {
            at,
            price: r.try_get::<Option<Decimal>, _>("fired_price")?.unwrap_or_default(),
            text: r.try_get::<Option<String>, _>("fired_text")?.unwrap_or_default(),
            while_down: r.try_get("while_down")?,
        }),
    };
    let rule = serde_json::from_str(&rule).map_err(json)?;
    let created: DateTime<Utc> = r.try_get("created_at")?;
    Ok(Alert {
        armed_at: r.try_get("armed_at")?,
        seen: serde_json::from_str(&seen).map_err(json)?,
        fired,
        restored: true,
        ..Alert::new(r.try_get("id")?, r.try_get("symbol")?, rule, r.try_get("note")?, None, created)
    })
}

/// The stored alerts, oldest first. One that cannot be read is left out with a warning: it must not stop the terminal.
///
/// # Errors
/// On any SQL error.
pub async fn load_alerts(pool: &PgPool, account: &str) -> Result<Vec<Alert>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, symbol, rule::text AS rule, note, seen::text AS seen, created_at, armed_at, fired_at, fired_price, fired_text, while_down \
         FROM tm_alerts WHERE account = $1 ORDER BY created_at, id",
    )
    .bind(account)
    .fetch_all(pool)
    .await?;
    let read = |r| alert_row(r).inspect_err(|e| tracing::warn!(error = %e, "terminal: a stored alert cannot be read")).ok();
    Ok(rows.iter().filter_map(read).collect())
}

/// Most named layouts per account.
pub const MAX_LAYOUTS: i64 = 50;

fn setting_row(r: &sqlx::postgres::PgRow) -> Result<dashboard_api::serializers::TmSettingDto, sqlx::Error> {
    let body: String = r.try_get("body")?;
    let at: DateTime<Utc> = r.try_get("updated_at")?;
    Ok(dashboard_api::serializers::TmSettingDto {
        name: r.try_get("name")?,
        body: serde_json::from_str(&body).unwrap_or(serde_json::Value::Null),
        updated_at: at.timestamp_millis(),
    })
}

/// Runs one saved-settings operation (F2-12) for `account`.
///
/// # Errors
/// On any SQL error, or a new layout past [`MAX_LAYOUTS`].
pub async fn settings_op(
    pool: &PgPool,
    account: &str,
    op: dashboard_api::terminal::SettingsOp,
) -> Result<Vec<dashboard_api::serializers::TmSettingDto>, String> {
    use dashboard_api::terminal::SettingsOp;
    let e = |e: sqlx::Error| e.to_string();
    match op {
        SettingsOp::Layouts => {
            let rows = sqlx::query("SELECT name, body::text AS body, updated_at FROM tm_layouts WHERE account = $1 ORDER BY updated_at DESC")
                .bind(account)
                .fetch_all(pool)
                .await
                .map_err(e)?;
            rows.iter().map(setting_row).collect::<Result<_, _>>().map_err(e)
        }
        SettingsOp::PutLayout { name, body } => {
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM tm_layouts WHERE account = $1 AND name <> $2")
                .bind(account)
                .bind(&name)
                .fetch_one(pool)
                .await
                .map_err(e)?;
            if n >= MAX_LAYOUTS {
                return Err(format!("at most {MAX_LAYOUTS} layouts"));
            }
            sqlx::query(
                "INSERT INTO tm_layouts (account, name, body, updated_at) VALUES ($1, $2, $3::jsonb, now()) \
                 ON CONFLICT (account, name) DO UPDATE SET body = EXCLUDED.body, updated_at = now()",
            )
            .bind(account)
            .bind(&name)
            .bind(json_text(&body))
            .execute(pool)
            .await
            .map_err(e)?;
            Ok(Vec::new())
        }
        SettingsOp::DeleteLayout { name } => {
            sqlx::query("DELETE FROM tm_layouts WHERE account = $1 AND name = $2").bind(account).bind(&name).execute(pool).await.map_err(e)?;
            Ok(Vec::new())
        }
        SettingsOp::Symbol { symbol } => {
            let rows = sqlx::query("SELECT symbol AS name, body::text AS body, updated_at FROM tm_symbol_settings WHERE account = $1 AND symbol = $2")
                .bind(account)
                .bind(&symbol)
                .fetch_all(pool)
                .await
                .map_err(e)?;
            rows.iter().map(setting_row).collect::<Result<_, _>>().map_err(e)
        }
        SettingsOp::PutSymbol { symbol, body } => {
            sqlx::query(
                "INSERT INTO tm_symbol_settings (account, symbol, body, updated_at) VALUES ($1, $2, $3::jsonb, now()) \
                 ON CONFLICT (account, symbol) DO UPDATE SET body = EXCLUDED.body, updated_at = now()",
            )
            .bind(account)
            .bind(&symbol)
            .bind(json_text(&body))
            .execute(pool)
            .await
            .map_err(e)?;
            Ok(Vec::new())
        }
    }
}

/// The API's settings function over `pool` for `account`.
#[must_use]
pub fn settings_handler(pool: PgPool, account: String) -> dashboard_api::terminal::SettingsFn {
    std::sync::Arc::new(move |op| {
        let pool = pool.clone();
        let account = account.clone();
        Box::pin(async move { settings_op(&pool, &account, op).await })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::exec::{FeeBook, PaperConfig, PaperExecution};
    use shared_core::market::Execution;
    use rust_decimal_macros::dec;
    use shared_core::market::{BookSnapshot, Instrument, InstrumentStatus, Kind, MdEvent, MdPayload, OrderKind, Tif, VenueId};
    use shared_core::types::{Level, Side};

    #[test]
    fn should_store_enums_as_their_serde_names() {
        assert_eq!(enum_text(&OrderStatus::PartiallyFilled), "partially_filled");
        assert_eq!(enum_text(&Side::Buy), "BUY");
        assert_eq!(enum_text(&shared_core::fees::Role::Maker), "maker");
    }

    /// Needs a scratch Postgres: `TM_TEST_DATABASE_URL=postgres://...`.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn should_write_ahead_record_and_restore_without_duplicates() {
        let url = std::env::var("TM_TEST_DATABASE_URL").expect("TM_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        test_schema(&pool).await;
        ensure_schema(&pool).await.unwrap();
        let acct = format!("test-{}", uuid::Uuid::new_v4());
        upsert_account(&pool, &acct, dec!(10000), "retail").await.unwrap();

        let id = InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
        let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
        let mk = || {
            let mut e = PaperExecution::new(
                PaperConfig { order_latency: chrono::Duration::zero(), cancel_latency: chrono::Duration::zero(), retain_terminal: 10 },
                fees.clone(),
            );
            e.register(Instrument {
                id: id.clone(),
                base: "BTC".into(),
                quote: "USDT".into(),
                settle: "USDT".into(),
                tick_size: dec!(0.1),
                lot_size: dec!(0.001),
                min_notional: None,
                contract_size: dec!(1),
                funding_interval_h: Some(8),
                status: InstrumentStatus::Trading,
                listed_at: None,
            });
            e
        };
        let mut e = mk();
        let now = Utc::now();
        let bk = MdEvent {
            instrument: id.clone(),
            ts_exchange: now,
            ts_local: now,
            payload: MdPayload::Book(BookSnapshot { bids: vec![Level::new(dec!(100), dec!(5))], asks: vec![Level::new(dec!(100.1), dec!(5))], sequence: None }),
        };
        e.on_market(&bk);
        let mkt = OrderRequest { client_id: "m1".into(), instrument: id.clone(), side: Side::Buy, qty: dec!(1), kind: OrderKind::Market, tif: Tif::Ioc, reduce_only: false };
        let lim = OrderRequest { client_id: "l1".into(), kind: OrderKind::Limit { price: dec!(99) }, tif: Tif::Gtc, ..mkt.clone() };
        for r in [&mkt, &lim] {
            assert!(insert_order(&pool, &acct, r, now).await.unwrap());
            let evs = e.submit(r.clone(), now);
            let views: Vec<OrderView> = e.order(&r.client_id).into_iter().collect();
            record(&pool, &acct, &evs, &views, &e.positions()).await.unwrap();
        }
        assert!(!insert_order(&pool, &acct, &mkt, now).await.unwrap(), "replay is a no-op");
        assert_eq!(get_order(&pool, &acct, "m1").await.unwrap().unwrap().view.status, OrderStatus::Filled);
        assert_eq!(fills(&pool, &acct, now - chrono::Duration::hours(1), 10).await.unwrap().len(), 1);

        let restored = load(&pool, &acct, now.date_naive()).await.unwrap();
        assert_eq!(restored.positions[0].qty, dec!(1));
        assert_eq!(restored.open_orders.len(), 1);
        let mut e2 = mk();
        e2.on_market(&bk);
        for p in restored.positions {
            e2.restore_position(p);
        }
        for o in restored.open_orders {
            e2.restore_order(o.clone(), now);
            e2.restore_order(o, now);
        }
        e2.advance(now);
        assert_eq!(e2.open_orders().len(), 1);
        assert!(e2.submit(lim, now).is_empty(), "restored client id stays idempotent");
        sqlx::query("DELETE FROM tm_orders WHERE account = $1").bind(&acct).execute(&pool).await.unwrap();
    }
}
