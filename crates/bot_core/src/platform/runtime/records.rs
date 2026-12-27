//! Database side of the control API (F3-22): what the host does not hold in
//! memory, the wishes of the owner, and pages of history.
//!
//! Pages are keyset pages, newest first: a cursor is the time (µs) and the key
//! of the last row, so rows that arrive meanwhile shift nothing.

use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use dashboard_api::strategies::{StEquityDto, StError, StEventDto, StFillDto, StOrderDto, StPage, StPageDto};
use serde::Serialize;
use serde_json::Value;
use shared_core::market::{OrderKind, OrderRequest};
use shared_core::math::decimal::to_f64;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use tokio::sync::{Semaphore, SemaphorePermit};

use super::fence::Db;
use super::restore::Saved;
use super::store::{self, account_id, DesiredState, Lifecycle};

/// Reads at once: they share the pool with the write-ahead of the orders.
const MAX_READS: usize = 2;
/// 9999-12-31, later than any row.
const END_OF_TIME_S: i64 = 253_402_214_400;

type Page<T> = Result<StPageDto<T>, StError>;

/// What the database knows about one instance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Facts {
    pub lifecycle: Lifecycle,
    pub desired: DesiredState,
    pub generation: u64,
    /// Equity at the start of the UTC day; `None` if it did not run today.
    pub day_start: Option<f64>,
    /// Last stored minute.
    pub equity: Option<f64>,
    pub equity_retail: Option<f64>,
    pub fills_1h: u64,
}

/// The large parts of one instance, `Null` where there is nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stored {
    pub snapshot: Value,
    pub snapshot_at: Option<DateTime<Utc>>,
    pub report: Value,
}

/// What the control part of the host needs from the database.
#[async_trait]
pub trait Records: Send + Sync {
    async fn facts(&self, now: DateTime<Utc>) -> Result<BTreeMap<String, Facts>, String>;
    async fn set_desired(&self, id: &str, desired: DesiredState, now: DateTime<Utc>) -> Result<(), String>;
    async fn set_lifecycle(&self, id: &str, lifecycle: Lifecycle, now: DateTime<Utc>) -> Result<(), String>;
    async fn stored(&self, id: &str) -> Result<Stored, StError>;
    async fn equity(&self, id: &str, page: StPage) -> Page<StEquityDto>;
    async fn fills(&self, id: &str, page: StPage) -> Page<StFillDto>;
    async fn orders(&self, id: &str, page: StPage) -> Page<StOrderDto>;
    async fn events(&self, id: &str, page: StPage) -> Page<StEventDto>;

    /// Whether what the host does is stored right now; must not block.
    fn is_up(&self) -> bool {
        true
    }
}

/// [`Records`] in `st_*` and `tm_*`.
#[derive(Debug)]
pub struct PgRecords {
    db: Db,
    /// Of `db`, for the reads.
    pool: PgPool,
    reads: Semaphore,
}

#[allow(clippy::needless_pass_by_value)]
fn db(e: sqlx::Error) -> StError {
    StError::Database(e.to_string())
}

fn decode<E: std::error::Error + Send + Sync + 'static>(e: E) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(e))
}

fn json(row: &PgRow, column: &str) -> Result<Value, sqlx::Error> {
    serde_json::from_str(&row.try_get::<String, _>(column)?).map_err(decode)
}

/// Text form of a unit enum, as in the database.
pub(super) fn name<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|j| j.as_str().map(str::to_owned)).unwrap_or_default()
}

fn cursor(at: DateTime<Utc>, key: &str) -> String {
    format!("{}.{key}", at.timestamp_micros())
}

/// Time and key to read below of; `first` is a key above all others.
fn below<K: std::str::FromStr>(page: &StPage, first: K) -> Result<(DateTime<Utc>, K), StError> {
    let Some(text) = &page.cursor else {
        return Ok((DateTime::from_timestamp(END_OF_TIME_S, 0).unwrap_or_default(), first));
    };
    let parse = || {
        let (micros, key) = text.split_once('.')?;
        let at = DateTime::from_timestamp_micros(micros.parse().ok()?)?;
        // Beyond this Postgres refuses the value and it would look like an outage.
        let sane = at.timestamp().abs() <= END_OF_TIME_S && !key.contains('\0');
        Some((at, key.parse().ok()?)).filter(|_| sane)
    };
    parse().ok_or(StError::BadCursor)
}

/// `rows` has one more than asked for if there is a next page.
fn paged<T>(
    rows: &[PgRow],
    page: &StPage,
    item: impl Fn(&PgRow) -> Result<T, sqlx::Error>,
    key: impl Fn(&T) -> String,
) -> Page<T> {
    let limit = usize::try_from(page.limit).unwrap_or(1);
    let items = rows.iter().take(limit).map(item).collect::<Result<Vec<_>, _>>().map_err(db)?;
    let next = if rows.len() > limit { items.last().map(key) } else { None };
    Ok(StPageDto { items, next })
}

fn to_order(r: &PgRow) -> Result<StOrderDto, sqlx::Error> {
    let req: OrderRequest = serde_json::from_str(&r.try_get::<String, _>("request")?).map_err(decode)?;
    let (kind, price, trigger) = match req.kind {
        OrderKind::Limit { price } => ("limit", Some(to_f64(price)), None),
        OrderKind::Market => ("market", None, None),
        OrderKind::StopMarket { trigger } => ("stop_market", None, Some(to_f64(trigger))),
    };
    Ok(StOrderDto {
        instrument: req.instrument.to_string(),
        side: name(&req.side),
        kind: kind.into(),
        price,
        trigger,
        qty: to_f64(req.qty),
        filled: r.try_get("filled")?,
        avg_price: r.try_get("avg_price")?,
        tif: name(&req.tif),
        reduce_only: req.reduce_only,
        status: r.try_get("status")?,
        reason: r.try_get("reason")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        client_id: req.client_id,
    })
}

impl PgRecords {
    #[must_use]
    pub fn new(db: impl Into<Db>) -> Self {
        let db = db.into();
        Self { pool: db.pool().clone(), db, reads: Semaphore::new(MAX_READS) }
    }

    async fn turn(&self) -> Result<SemaphorePermit<'_>, StError> {
        self.reads.acquire().await.map_err(|e| StError::Database(e.to_string()))
    }

    async fn try_facts(&self, now: DateTime<Utc>) -> Result<BTreeMap<String, Facts>, sqlx::Error> {
        let rows = sqlx::query(
            "SELECT i.id, i.lifecycle, i.desired_state, i.generation, d.start_equity::float8 AS day_start, \
                    e.equity::float8 AS equity, e.equity_retail::float8 AS equity_retail, \
                    (SELECT count(*) FROM tm_fills f WHERE f.account = 'st:' || i.id AND f.ts > $2) AS fills_1h \
             FROM st_instances i \
             LEFT JOIN tm_risk_days d ON d.account = 'st:' || i.id AND d.day = $1 \
             LEFT JOIN LATERAL (SELECT equity, equity_retail FROM st_equity WHERE instance = i.id ORDER BY ts DESC LIMIT 1) e ON TRUE",
        )
        .bind(now.date_naive())
        .bind(now - Duration::hours(1))
        .fetch_all(&self.pool)
        .await?;
        let text = |r: &PgRow, column: &str| r.try_get::<String, _>(column).map(Value::String);
        rows.iter()
            .map(|r| {
                let facts = Facts {
                    lifecycle: serde_json::from_value(text(r, "lifecycle")?).map_err(decode)?,
                    desired: serde_json::from_value(text(r, "desired_state")?).map_err(decode)?,
                    generation: u64::try_from(r.try_get::<i64, _>("generation")?).map_err(decode)?,
                    day_start: r.try_get("day_start")?,
                    equity: r.try_get("equity")?,
                    equity_retail: r.try_get("equity_retail")?,
                    fills_1h: u64::try_from(r.try_get::<i64, _>("fills_1h")?).map_err(decode)?,
                };
                Ok((r.try_get("id")?, facts))
            })
            .collect()
    }

    async fn try_stored(&self, id: &str) -> Result<Stored, sqlx::Error> {
        let snapshot = store::load_snapshot(&self.pool, id).await?;
        let snapshot_at = snapshot.as_ref().map(|s| s.ts);
        // Only the strategy's own part; the rest is for the restart.
        let state = snapshot.and_then(|s| serde_json::from_value::<Saved>(s.data).ok()).and_then(|s| s.state);
        let report = sqlx::query("SELECT detail::text AS detail FROM st_equity WHERE instance = $1 ORDER BY ts DESC LIMIT 1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        let report = report.map(|r| json(&r, "detail")).transpose()?;
        Ok(Stored { snapshot: state.unwrap_or_default(), snapshot_at, report: report.unwrap_or_default() })
    }
}

#[async_trait]
impl Records for PgRecords {
    fn is_up(&self) -> bool {
        self.db.is_open()
    }

    async fn facts(&self, now: DateTime<Utc>) -> Result<BTreeMap<String, Facts>, String> {
        self.try_facts(now).await.map_err(|e| e.to_string())
    }

    async fn set_desired(&self, id: &str, desired: DesiredState, now: DateTime<Utc>) -> Result<(), String> {
        let stored = async {
            let mut tx = self.db.begin().await?;
            store::set_desired(&mut *tx, id, desired, now).await?;
            tx.commit().await
        };
        stored.await.map_err(|e: sqlx::Error| e.to_string())
    }

    async fn set_lifecycle(&self, id: &str, lifecycle: Lifecycle, now: DateTime<Utc>) -> Result<(), String> {
        let stored = async {
            let mut tx = self.db.begin().await?;
            store::set_lifecycle(&mut *tx, id, lifecycle, now).await?;
            tx.commit().await
        };
        stored.await.map_err(|e: sqlx::Error| e.to_string())
    }

    async fn stored(&self, id: &str) -> Result<Stored, StError> {
        let _turn = self.turn().await?;
        self.try_stored(id).await.map_err(db)
    }

    async fn equity(&self, id: &str, page: StPage) -> Page<StEquityDto> {
        // One row per minute: the time is the key.
        let (at, _) = below(&page, String::new())?;
        let _turn = self.turn().await?;
        let rows = sqlx::query(
            "SELECT ts, equity::float8 AS equity, realized::float8 AS realized, unrealized::float8 AS unrealized, fees::float8 AS fees, \
                    funding::float8 AS funding, equity_retail::float8 AS equity_retail \
             FROM st_equity WHERE instance = $1 AND ts < $2 ORDER BY ts DESC LIMIT $3",
        )
        .bind(id)
        .bind(at)
        .bind(page.limit + 1)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let item = |r: &PgRow| {
            Ok(StEquityDto {
                ts: r.try_get("ts")?,
                equity: r.try_get("equity")?,
                realized: r.try_get("realized")?,
                unrealized: r.try_get("unrealized")?,
                fees: r.try_get("fees")?,
                funding: r.try_get("funding")?,
                equity_retail: r.try_get("equity_retail")?,
            })
        };
        paged(&rows, &page, item, |p| cursor(p.ts, ""))
    }

    async fn fills(&self, id: &str, page: StPage) -> Page<StFillDto> {
        let (at, key) = below(&page, i64::MAX)?;
        let _turn = self.turn().await?;
        let rows = sqlx::query(
            "SELECT id, client_id, instrument, side, price::float8 AS price, qty::float8 AS qty, role, fee::float8 AS fee, ts \
             FROM tm_fills WHERE account = $1 AND (ts, id) < ($2, $3) ORDER BY ts DESC, id DESC LIMIT $4",
        )
        .bind(account_id(id))
        .bind(at)
        .bind(key)
        .bind(page.limit + 1)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let item = |r: &PgRow| {
            Ok(StFillDto {
                id: r.try_get("id")?,
                client_id: r.try_get("client_id")?,
                instrument: r.try_get("instrument")?,
                side: r.try_get("side")?,
                price: r.try_get("price")?,
                qty: r.try_get("qty")?,
                role: r.try_get("role")?,
                fee: r.try_get("fee")?,
                ts: r.try_get("ts")?,
            })
        };
        paged(&rows, &page, item, |f| cursor(f.ts, &f.id.to_string()))
    }

    async fn orders(&self, id: &str, page: StPage) -> Page<StOrderDto> {
        let (at, key) = below(&page, String::new())?;
        let _turn = self.turn().await?;
        let table = store::all_orders(&self.pool).await.map_err(db)?;
        // `created_at <= $2` says nothing new, but only that skips the days of the archive after the cursor.
        let query = format!(
            "SELECT request::text AS request, status, filled_qty::float8 AS filled, avg_price::float8 AS avg_price, reason, created_at, updated_at \
             FROM {table} WHERE account = $1 AND created_at <= $2 AND (created_at, client_id) < ($2, $3) \
             ORDER BY created_at DESC, client_id DESC LIMIT $4"
        );
        let rows = sqlx::query(&query)
        .bind(account_id(id))
        .bind(at)
        .bind(key)
        .bind(page.limit + 1)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        paged(&rows, &page, to_order, |o| cursor(o.created_at, &o.client_id))
    }

    async fn events(&self, id: &str, page: StPage) -> Page<StEventDto> {
        let (at, key) = below(&page, i64::MAX)?;
        let _turn = self.turn().await?;
        let rows = sqlx::query(
            "SELECT id, generation, ts, kind, detail::text AS detail FROM st_events \
             WHERE instance = $1 AND (ts, id) < ($2, $3) ORDER BY ts DESC, id DESC LIMIT $4",
        )
        .bind(id)
        .bind(at)
        .bind(key)
        .bind(page.limit + 1)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let item = |r: &PgRow| {
            Ok(StEventDto {
                id: r.try_get("id")?,
                generation: r.try_get("generation")?,
                ts: r.try_get("ts")?,
                kind: r.try_get("kind")?,
                detail: json(r, "detail")?,
            })
        };
        paged(&rows, &page, item, |e| cursor(e.ts, &e.id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use chrono::DurationRound;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use serde_json::json;
    use shared_core::market::Tif;
    use shared_core::types::Side;
    use tokio::sync::OnceCell;

    use super::super::store::{bump_generation, log_event, register_instance, save_equity, write_intents, EquityPoint, EventRow};
    use super::super::testkit::{btc, cfg};
    use super::*;

    fn page(limit: i64, cursor: Option<&str>) -> StPage {
        StPage { limit, cursor: cursor.map(str::to_owned) }
    }

    #[test]
    fn should_read_back_its_own_cursors_and_refuse_any_other() {
        let at = DateTime::from_timestamp_micros(1_800_000_000_123_456).unwrap();
        assert_eq!(below(&page(1, Some(&cursor(at, "42"))), 0_i64), Ok((at, 42)));
        // Client ids may hold a dot themselves.
        assert_eq!(below(&page(1, Some(&cursor(at, "st-a.1"))), String::new()), Ok((at, "st-a.1".to_owned())));
        for bad in ["", "7", ".", "x.1", "1.x", "1.", "99999999999999999999.1", "9223372036854775807.1", "-9223372036854775808.1"] {
            assert_eq!(below(&page(1, Some(bad)), 0_i64), Err(StError::BadCursor), "{bad:?}");
        }
        assert_eq!(below(&page(1, Some("1.a\0b")), String::new()), Err(StError::BadCursor));
        let (first, key) = below(&page(1, None), i64::MAX).unwrap();
        assert!(first > at && key == i64::MAX);
    }

    /// Scratch database only: `ST_TEST_DATABASE_URL=postgres://...`.
    async fn records() -> PgRecords {
        static SCHEMA_APPLIED: OnceCell<()> = OnceCell::const_new();
        let pool = PgPool::connect(&std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL")).await.unwrap();
        SCHEMA_APPLIED.get_or_init(|| async { store::ensure_schema(&pool).await.unwrap() }).await;
        PgRecords::new(pool)
    }

    fn now() -> DateTime<Utc> {
        Utc::now().duration_trunc(Duration::microseconds(1)).unwrap()
    }

    /// A fresh instance per test run.
    async fn registered(r: &PgRecords, at: DateTime<Utc>) -> String {
        let mut c = cfg(0);
        c.id = format!("t-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        register_instance(&r.pool, &c, at).await.unwrap();
        c.id
    }

    async fn fill(r: &PgRecords, id: &str, client_id: &str, ts: DateTime<Utc>) {
        sqlx::query(
            "INSERT INTO tm_fills (account, client_id, instrument, side, price, qty, role, fee, ts) \
             VALUES ($1, $2, 'x', 'BUY', 100.5, 0.25, 'maker', 0.01, $3)",
        )
        .bind(account_id(id))
        .bind(client_id)
        .bind(ts)
        .execute(&r.pool)
        .await
        .unwrap();
    }

    /// Reads to the end, `limit` at a time, and returns the keys.
    macro_rules! walk {
        ($records:expr, $what:ident, $id:expr, $limit:expr, $key:expr) => {{
            let (mut keys, mut at, mut pages) = (Vec::new(), None, 0);
            loop {
                let p = $records.$what($id, page($limit, at.as_deref())).await.unwrap();
                assert!(p.items.len() <= usize::try_from($limit).unwrap());
                keys.extend(p.items.iter().map($key));
                pages += 1;
                match p.next {
                    Some(next) => at = Some(next),
                    None => break (keys, pages),
                }
            }
        }};
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn should_page_through_everything_once_also_within_one_instant() {
        let r = records().await;
        let t0 = now();
        let (id, other) = (registered(&r, t0).await, registered(&r, t0).await);
        // Three rows at t0 + 1 s: a page ends between them.
        let at = |i: i64| t0 + Duration::seconds([0, 1, 1, 1, 2][usize::try_from(i).unwrap()]);
        for i in 0..5 {
            let name = format!("c{i}");
            for id in [&id, &other] {
                fill(&r, id, &name, at(i)).await;
                let order = OrderRequest {
                    client_id: name.clone(),
                    instrument: btc(),
                    side: Side::Sell,
                    qty: dec!(0.5),
                    kind: OrderKind::Limit { price: dec!(99.5) },
                    tif: Tif::PostOnly,
                    reduce_only: false,
                };
                write_intents(&r.pool, &account_id(id), &[order], at(i)).await.unwrap();
                let event = EventRow { instance: Some(id.clone()), generation: None, ts: at(i), kind: name.clone(), detail: json!({ "i": i }) };
                log_event(&r.pool, &event).await.unwrap();
                let point = EquityPoint {
                    ts: t0 + Duration::minutes(i),
                    equity: Decimal::from(10_000 + i),
                    realized: Decimal::ZERO,
                    unrealized: Decimal::ZERO,
                    fees: Decimal::ZERO,
                    funding: Decimal::ZERO,
                    equity_retail: None,
                    detail: json!({ "pnl": i }),
                };
                save_equity(&r.pool, id, &point).await.unwrap();
            }
        }
        let newest_first = ["c4", "c3", "c2", "c1", "c0"].map(str::to_owned).to_vec();
        for (limit, pages) in [(1, 5), (2, 3), (3, 2), (5, 1), (100, 1)] {
            assert_eq!(walk!(r, fills, &id, limit, |f| f.client_id.clone()), (newest_first.clone(), pages));
            assert_eq!(walk!(r, orders, &id, limit, |o| o.client_id.clone()), (newest_first.clone(), pages));
            assert_eq!(walk!(r, events, &id, limit, |e| e.kind.clone()), (newest_first.clone(), pages));
            let (equity, n) = walk!(r, equity, &id, limit, |p| p.equity);
            assert_eq!((equity, n), (vec![10_004.0, 10_003.0, 10_002.0, 10_001.0, 10_000.0], pages));
        }
        let first = r.orders(&id, page(1, None)).await.unwrap();
        let o = &first.items[0];
        assert_eq!((o.side.as_str(), o.kind.as_str(), o.tif.as_str(), o.status.as_str()), ("SELL", "limit", "post_only", "pending"));
        assert_eq!((o.price, o.qty, o.filled, o.avg_price, o.created_at), (Some(99.5), 0.5, 0.0, None, at(4)));
        // Newer rows do not move a page that was started before them.
        fill(&r, &id, "late", t0 + Duration::hours(1)).await;
        let second = r.orders(&id, page(1, first.next.as_deref())).await.unwrap();
        assert_eq!(second.items[0].client_id, "c3");

        assert_eq!(r.fills(&id, page(5, Some("nonsense"))).await, Err(StError::BadCursor));
        assert!(r.fills("nobody", page(5, None)).await.unwrap().items.is_empty());
        assert_eq!(r.stored(&id).await.unwrap().report, json!({ "pnl": 4 }));
        assert_eq!(r.stored("nobody").await.unwrap(), Stored::default());
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn should_know_the_wishes_of_the_owner_and_the_day_so_far() {
        let r = records().await;
        let t0 = now();
        let id = registered(&r, t0).await;
        let fresh = r.facts(t0).await.unwrap()[&id];
        assert_eq!(
            fresh,
            Facts {
                lifecycle: Lifecycle::Candidate,
                desired: DesiredState::Stopped,
                generation: 0,
                day_start: None,
                equity: None,
                equity_retail: None,
                fills_1h: 0
            }
        );
        r.set_desired(&id, DesiredState::Running, t0).await.unwrap();
        r.set_lifecycle(&id, Lifecycle::Retired, t0).await.unwrap();
        assert!(r.set_desired("nobody", DesiredState::Running, t0).await.is_err());
        bump_generation(&r.pool, &id, t0).await.unwrap();
        fill(&r, &id, "new", t0 - Duration::minutes(59)).await;
        fill(&r, &id, "old", t0 - Duration::minutes(61)).await;
        for (day, start) in [(t0.date_naive(), 9_990), (t0.date_naive().pred_opt().unwrap(), 5)] {
            sqlx::query("INSERT INTO tm_risk_days (account, day, start_equity) VALUES ($1, $2, $3)")
                .bind(account_id(&id))
                .bind(day)
                .bind(Decimal::from(start))
                .execute(&r.pool)
                .await
                .unwrap();
        }
        let facts = r.facts(t0).await.unwrap()[&id];
        assert_eq!((facts.lifecycle, facts.desired, facts.generation), (Lifecycle::Retired, DesiredState::Running, 1));
        assert_eq!((facts.day_start, facts.fills_1h), (Some(9_990.0), 1));
    }
}
