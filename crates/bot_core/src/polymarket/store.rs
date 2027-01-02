//! `TimescaleDB` storage for `pm_bot` (S5-D01): schema bootstrap and a batched
//! writer. The engine sends [`Row`]s on an mpsc channel; the writer flushes
//! every [`FLUSH_EVERY`] in one multi-row INSERT per table. A failed write is
//! logged and dropped (paper data; the engine never blocks on the database),
//! except what a restart needs: market rows and positions are carried into the
//! next flush until they are in. Fills and positions commit together.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, QueryBuilder, Row as _};
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;
use tracing::{info, warn};

use super::book::YesBook;
use super::types::{PmMarket, RewardParams};

/// Same file the sqlx migrator embeds for `mm_bot` (idempotent, see its header).
const SCHEMA: &str = include_str!("../../../../migrations/20260101000018_polymarket.up.sql");
/// PM-04: the carried position per market (idempotent, same rule).
const SCHEMA_POSITIONS: &str = include_str!("../../../../migrations/20260101000031_pm_positions.up.sql");
const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// Flushes at shutdown while markets or positions are still unwritten, and the pause between two.
const FINAL_TRIES: u32 = 3;
const FINAL_PAUSE: Duration = Duration::from_millis(500);
/// Rows per INSERT (Postgres caps bind parameters at 65535).
const CHUNK: usize = 1000;

/// Applies the S5 schema (idempotent).
///
/// # Errors
/// On any SQL error.
pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SCHEMA).execute(pool).await?;
    sqlx::raw_sql(SCHEMA_POSITIONS).execute(pool).await.map(|_| ())
}

/// What `pm_bot` needs from the database before it may start: the schema and the
/// positions carried from the previous run. Both belong to the wait of
/// `persistence::db::open` (OPS-02): a bot that started flat because one query
/// failed would overwrite the stored position at its first fill.
///
/// # Errors
/// On any SQL error.
pub async fn prepare(pool: &PgPool) -> Result<Carried, sqlx::Error> {
    ensure_schema(pool).await?;
    load_positions(pool).await
}

/// One market's paper position (PM-04): what a restart must not lose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Position {
    /// YES shares (> 0 long YES, < 0 long NO).
    pub inv: Decimal,
    /// USD paid for the open position.
    pub cost: Decimal,
    /// USD received minus USD paid (trade P&L = cash + inv x mark).
    pub cash: Decimal,
}

/// A market with a carried position, as read back at start.
#[derive(Debug, Clone)]
pub struct Restored {
    pub market: PmMarket,
    pub position: Position,
    /// Mid of the last recorded two-sided book (`pm_book`): the mark until the live book arrives.
    pub mid: Option<Decimal>,
}

/// The positions of the previous run.
#[derive(Debug, Clone, Default)]
pub struct Carried {
    /// Markets that can be quoted again at once.
    pub held: Vec<Restored>,
    /// Positions by condition id whose `pm_markets` row is missing (its write failed): there are no tokens to subscribe
    /// to until a selection lists the market (`Engine::await_listing`).
    pub unlisted: HashMap<String, Position>,
    /// Rewards that belong to those positions, by condition id (PM-06).
    pub rewards: HashMap<String, f64>,
}

/// Reads every position that is still open, with the data needed to quote its
/// market again (from `pm_markets`) where there is any.
///
/// # Errors
/// On any SQL error.
pub async fn load_positions(pool: &PgPool) -> Result<Carried, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT p.condition_id, p.inv, p.cost, p.cash,
                m.condition_id AS m_cond, m.question, m.slug, m.yes_token, m.no_token, m.outcome_yes, m.outcome_no,
                m.tick, m.min_order_size, m.rate_per_day, m.min_size, m.max_spread_c, m.end_date, b.mid, w.rewards_usd
           FROM pm_positions p LEFT JOIN pm_markets m ON m.condition_id = p.condition_id
           -- PM-06: rewards of the same stretch as `cash`, which starts at 0 where the selection starts a market
           -- afresh ('selected'). A carried position is 'restored'; both at one instant is the PM-05 wait for the
           -- listing, which continues the stretch. pm_rewards has no retention.
           LEFT JOIN LATERAL (
                SELECT COALESCE(sum(usd), 0) AS rewards_usd FROM pm_rewards
                 WHERE condition_id = p.condition_id AND ts >= COALESCE((
                       SELECT max(s.ts) FROM pm_risk_events s
                        WHERE s.condition_id = p.condition_id AND s.kind = 'selected' AND NOT EXISTS (
                              SELECT 1 FROM pm_risk_events c
                               WHERE c.condition_id = s.condition_id AND c.kind = 'restored' AND c.ts = s.ts)
                 ), '-infinity')
           ) w ON TRUE
           LEFT JOIN LATERAL (
                SELECT (bid_px[1] + ask_px[1]) / 2 AS mid FROM pm_book
                 WHERE condition_id = p.condition_id AND cardinality(bid_px) > 0 AND cardinality(ask_px) > 0
                 ORDER BY ts DESC LIMIT 1
           ) b ON TRUE
          WHERE p.inv <> 0
          ORDER BY p.condition_id",
    )
    .fetch_all(pool)
    .await?;
    let mut out = Carried::default();
    for r in &rows {
        let id: String = r.try_get("condition_id")?;
        out.rewards.insert(id.clone(), r.try_get("rewards_usd")?);
        if let Some(x) = restored_from_row(r)? {
            out.held.push(x);
        } else {
            warn!(condition_id = %id, "pm position has no pm_markets row; it waits until a selection lists the market");
            out.unlisted.insert(id, position_from_row(r)?);
        }
    }
    Ok(out)
}

fn position_from_row(r: &PgRow) -> Result<Position, sqlx::Error> {
    Ok(Position { inv: r.try_get("inv")?, cost: r.try_get("cost")?, cash: r.try_get("cash")? })
}

fn restored_from_row(r: &PgRow) -> Result<Option<Restored>, sqlx::Error> {
    if r.try_get::<Option<String>, _>("m_cond")?.is_none() {
        return Ok(None);
    }
    let market = PmMarket {
        condition_id: r.try_get("condition_id")?,
        question: r.try_get("question")?,
        slug: r.try_get("slug")?,
        yes_token: r.try_get("yes_token")?,
        no_token: r.try_get("no_token")?,
        outcomes: [r.try_get("outcome_yes")?, r.try_get("outcome_no")?],
        tick: r.try_get("tick")?,
        min_order_size: r.try_get("min_order_size")?,
        rewards: RewardParams {
            rate_per_day: r.try_get::<Decimal, _>("rate_per_day")?.to_f64().unwrap_or(0.0),
            min_size: r.try_get("min_size")?,
            max_spread_c: r.try_get("max_spread_c")?,
        },
        end_date: r.try_get("end_date")?,
        // The listing's price / volume fields only feed the selector; the next scan refreshes them.
        price: 0.5,
        volume_24h: 0.0,
        competitiveness: 0.0,
        one_day_change: 0.0,
    };
    Ok(Some(Restored { market, position: position_from_row(r)?, mid: r.try_get("mid")? }))
}

/// Mid history per condition id since `since`, oldest first: the adjusted mid of
/// the first recorded book (`pm_book`) of every minute, `(ms, mid)`. Seeds the
/// trend guard at start.
///
/// # Errors
/// On any SQL error.
pub async fn load_trend(pool: &PgPool, since: DateTime<Utc>) -> Result<HashMap<String, Vec<(i64, f64)>>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT DISTINCT ON (b.condition_id, date_trunc('minute', b.ts))
                b.condition_id, b.ts, m.min_size, b.bid_px, b.bid_sz, b.ask_px, b.ask_sz
           FROM pm_book b JOIN pm_markets m ON m.condition_id = b.condition_id
          WHERE b.ts >= $1
          ORDER BY b.condition_id, date_trunc('minute', b.ts), b.ts",
    )
    .bind(since)
    .fetch_all(pool)
    .await?;
    let mut out: HashMap<String, Vec<(i64, f64)>> = HashMap::new();
    for r in &rows {
        let levels = |px: &str, sz: &str| -> Result<Vec<(Decimal, Decimal)>, sqlx::Error> {
            Ok(r.try_get::<Vec<Decimal>, _>(px)?.into_iter().zip(r.try_get::<Vec<Decimal>, _>(sz)?).collect())
        };
        let ts: DateTime<Utc> = r.try_get("ts")?;
        let mut book = YesBook::default();
        book.snapshot(&levels("bid_px", "bid_sz")?, &levels("ask_px", "ask_sz")?, ts.timestamp_millis());
        if let Some(mid) = book.adj_mid(r.try_get("min_size")?).and_then(|m| m.to_f64()) {
            out.entry(r.try_get("condition_id")?).or_default().push((ts.timestamp_millis(), mid));
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub enum Row {
    Market(Box<PmMarket>),
    Book { ts: DateTime<Utc>, cond: String, bids: Vec<(Decimal, Decimal)>, asks: Vec<(Decimal, Decimal)> },
    Print { ts: DateTime<Utc>, recv: DateTime<Utc>, cond: String, price: Decimal, size: Decimal, taker: &'static str, from_no: bool },
    Quote { ts: DateTime<Utc>, cond: String, side: &'static str, price: Option<Decimal>, size: Option<Decimal>, reason: Option<String> },
    Fill { ts: DateTime<Utc>, cond: String, side: &'static str, price: Decimal, size: Decimal, through: bool, mid: Option<Decimal> },
    Reward { ts: DateTime<Utc>, cond: String, adj_mid: f64, our_q: f64, crowd_q: f64, share: f64, usd: f64 },
    Event { ts: DateTime<Utc>, cond: String, kind: String, detail: String },
    Pnl { ts: DateTime<Utc>, cond: String, mid: Option<f64>, inventory: f64, cash: f64, trade_pnl: f64, rewards_usd: f64, worst_loss: f64 },
    /// Latest paper position of a market (upserted into `pm_positions`; the last row per market in a flush wins).
    Position { ts: DateTime<Utc>, cond: String, position: Position },
    /// PM-07: a settled market: the `settled` event, the flat position and the last `pm_pnl` row. Written in one
    /// transaction and retried until it is in (a restart would else bring the position back).
    Settled { ts: DateTime<Utc>, cond: String, detail: String, cash: Decimal, yes_pays: f64, rewards_usd: f64 },
}

#[derive(Default)]
struct Batch {
    /// Latest listing data per condition id.
    markets: BTreeMap<String, PmMarket>,
    books: Vec<Row>,
    prints: Vec<Row>,
    quotes: Vec<Row>,
    fills: Vec<Row>,
    rewards: Vec<Row>,
    events: Vec<Row>,
    pnl: Vec<Row>,
    positions: BTreeMap<String, (DateTime<Utc>, Position)>,
    settled: Vec<Row>,
}

impl Batch {
    fn push(&mut self, r: Row) {
        match r {
            Row::Market(m) => {
                self.markets.insert(m.condition_id.clone(), *m);
            }
            Row::Book { .. } => self.books.push(r),
            Row::Print { .. } => self.prints.push(r),
            Row::Quote { .. } => self.quotes.push(r),
            Row::Fill { .. } => self.fills.push(r),
            Row::Reward { .. } => self.rewards.push(r),
            Row::Event { .. } => self.events.push(r),
            Row::Pnl { .. } => self.pnl.push(r),
            Row::Position { ts, cond, position } => {
                self.positions.insert(cond, (ts, position));
            }
            Row::Settled { ts, ref cond, cash, .. } => {
                self.positions.insert(cond.clone(), (ts, Position { cash, ..Position::default() }));
                self.settled.push(r);
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.markets.is_empty()
            && self.books.is_empty()
            && self.prints.is_empty()
            && self.quotes.is_empty()
            && self.fills.is_empty()
            && self.rewards.is_empty()
            && self.events.is_empty()
            && self.pnl.is_empty()
            && self.positions.is_empty()
            && self.settled.is_empty()
    }
}

/// Runs the writer until the channel closes (then flushes what is left).
pub async fn run_writer(pool: PgPool, run_id: String, mut rx: mpsc::Receiver<Row>) {
    let mut batch = Batch::default();
    let mut tick = tokio::time::interval(FLUSH_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            r = rx.recv() => {
                let Some(r) = r else { break };
                batch.push(r);
            }
            _ = tick.tick() => {
                if !batch.is_empty() {
                    batch = flush(&pool, &run_id, std::mem::take(&mut batch)).await;
                    // A slow flush (database away) must not leave a tick due at once: drain the channel first.
                    tick.reset();
                }
            }
        }
    }
    for attempt in 1..=FINAL_TRIES {
        batch = flush(&pool, &run_id, std::mem::take(&mut batch)).await;
        if batch.is_empty() || attempt == FINAL_TRIES {
            break;
        }
        tokio::time::sleep(FINAL_PAUSE).await;
    }
    if !batch.is_empty() {
        warn!(
            markets = batch.markets.len(),
            positions = batch.positions.len(),
            settled = batch.settled.len(),
            "pm store writer stops with unwritten rows"
        );
    }
    info!("pm store writer stopped");
}

async fn exec(pool: &PgPool, what: &str, mut qb: QueryBuilder<'_, Postgres>) {
    if let Err(err) = qb.build().execute(pool).await {
        warn!(table = what, error = %err, "pm store insert failed; rows dropped");
    }
}

fn split<T>(v: &[T]) -> impl Iterator<Item = &[T]> {
    v.chunks(CHUNK)
}

/// Upserts the listing data on one connection (a database that is away costs one acquire timeout,
/// not one per market) and returns the rows that did not get in.
async fn write_markets(pool: &PgPool, markets: BTreeMap<String, PmMarket>) -> BTreeMap<String, PmMarket> {
    if markets.is_empty() {
        return markets;
    }
    let mut conn = match pool.acquire().await {
        Ok(c) => c,
        Err(err) => {
            warn!(error = %err, markets = markets.len(), "pm_markets upsert failed; retried at the next flush");
            return markets;
        }
    };
    let mut failed = BTreeMap::new();
    for (cond, m) in markets {
        let q = sqlx::query(
            "INSERT INTO pm_markets (condition_id, question, slug, yes_token, no_token, outcome_yes, outcome_no, tick,
               min_order_size, rate_per_day, min_size, max_spread_c, end_date, updated_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,now())
             ON CONFLICT (condition_id) DO UPDATE SET question = EXCLUDED.question, tick = EXCLUDED.tick,
               min_order_size = EXCLUDED.min_order_size, rate_per_day = EXCLUDED.rate_per_day,
               min_size = EXCLUDED.min_size, max_spread_c = EXCLUDED.max_spread_c, end_date = EXCLUDED.end_date,
               updated_at = now()",
        )
        .bind(&m.condition_id)
        .bind(&m.question)
        .bind(&m.slug)
        .bind(&m.yes_token)
        .bind(&m.no_token)
        .bind(&m.outcomes[0])
        .bind(&m.outcomes[1])
        .bind(m.tick)
        .bind(m.min_order_size)
        .bind(Decimal::try_from(m.rewards.rate_per_day).unwrap_or_default())
        .bind(m.rewards.min_size)
        .bind(m.rewards.max_spread_c)
        .bind(m.end_date);
        if let Err(err) = q.execute(&mut *conn).await {
            warn!(error = %err, "pm_markets upsert failed; retried at the next flush");
            failed.insert(cond, m);
        }
    }
    failed
}

/// Fills and the positions they led to, in one transaction: a restart never
/// reads a position older than the fills on record. Settlements go with them.
async fn write_fills_and_positions(
    pool: &PgPool,
    run_id: &str,
    fills: &[Row],
    positions: &BTreeMap<String, (DateTime<Utc>, Position)>,
    settled: &[Row],
) -> Result<(), sqlx::Error> {
    if fills.is_empty() && positions.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    for chunk in split(fills) {
        let mut qb = QueryBuilder::new("INSERT INTO pm_fills (ts, run_id, condition_id, side, price, size, through, mid) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Fill { ts, cond, side, price, size, through, mid } = r {
                s.push_bind(*ts).push_bind(run_id.to_string()).push_bind(cond.clone()).push_bind(*side).push_bind(*price).push_bind(*size).push_bind(*through).push_bind(*mid);
            }
        });
        qb.build().execute(&mut *tx).await?;
    }
    // Few rows (one per market that traded in this flush): one upsert each.
    for (cond, (ts, p)) in positions {
        sqlx::query(
            "INSERT INTO pm_positions (condition_id, inv, cost, cash, run_id, updated_at) VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT (condition_id) DO UPDATE SET inv = EXCLUDED.inv, cost = EXCLUDED.cost, cash = EXCLUDED.cash,
               run_id = EXCLUDED.run_id, updated_at = EXCLUDED.updated_at",
        )
        .bind(cond)
        .bind(p.inv)
        .bind(p.cost)
        .bind(p.cash)
        .bind(run_id)
        .bind(*ts)
        .execute(&mut *tx)
        .await?;
    }
    for r in settled {
        let Row::Settled { ts, cond, detail, cash, yes_pays, rewards_usd } = r else { continue };
        sqlx::query("INSERT INTO pm_risk_events (ts, run_id, condition_id, kind, detail) VALUES ($1,$2,$3,'settled',$4)")
            .bind(*ts)
            .bind(run_id)
            .bind(cond)
            .bind(detail)
            .execute(&mut *tx)
            .await?;
        let cash = cash.to_f64().unwrap_or(0.0);
        sqlx::query(
            "INSERT INTO pm_pnl (ts, run_id, condition_id, mid, inventory, cash, trade_pnl, rewards_usd, worst_loss)
             VALUES ($1,$2,$3,$4,0,$5,$5,$6,0)",
        )
        .bind(*ts)
        .bind(run_id)
        .bind(cond)
        .bind(*yes_pays)
        .bind(cash)
        .bind(*rewards_usd)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// Writes one batch. Returns what a restart needs and could not be written
/// (market rows, positions) as the start of the next batch.
#[allow(clippy::too_many_lines)]
async fn flush(pool: &PgPool, run_id: &str, mut b: Batch) -> Batch {
    let mut keep = Batch { markets: write_markets(pool, std::mem::take(&mut b.markets)).await, ..Batch::default() };
    if let Err(err) = write_fills_and_positions(pool, run_id, &b.fills, &b.positions, &b.settled).await {
        warn!(error = %err, fills = b.fills.len(), positions = b.positions.len(), "pm fills not written (dropped), positions retried");
        keep.positions = std::mem::take(&mut b.positions);
        keep.settled = std::mem::take(&mut b.settled);
    }
    for chunk in split(&b.books) {
        let mut qb = QueryBuilder::new("INSERT INTO pm_book (ts, condition_id, bid_px, bid_sz, ask_px, ask_sz) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Book { ts, cond, bids, asks } = r {
                let col = |v: &[(Decimal, Decimal)], i: usize| v.iter().map(|l| if i == 0 { l.0 } else { l.1 }).collect::<Vec<_>>();
                s.push_bind(*ts).push_bind(cond.clone()).push_bind(col(bids, 0)).push_bind(col(bids, 1)).push_bind(col(asks, 0)).push_bind(col(asks, 1));
            }
        });
        exec(pool, "pm_book", qb).await;
    }
    for chunk in split(&b.prints) {
        let mut qb = QueryBuilder::new("INSERT INTO pm_prints (ts, recv_ts, condition_id, price, size, taker, from_no) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Print { ts, recv, cond, price, size, taker, from_no } = r {
                s.push_bind(*ts).push_bind(*recv).push_bind(cond.clone()).push_bind(*price).push_bind(*size).push_bind(*taker).push_bind(*from_no);
            }
        });
        exec(pool, "pm_prints", qb).await;
    }
    for chunk in split(&b.quotes) {
        let mut qb = QueryBuilder::new("INSERT INTO pm_quotes (ts, run_id, condition_id, side, price, size, reason) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Quote { ts, cond, side, price, size, reason } = r {
                s.push_bind(*ts).push_bind(run_id.to_string()).push_bind(cond.clone()).push_bind(*side).push_bind(*price).push_bind(*size).push_bind(reason.clone());
            }
        });
        exec(pool, "pm_quotes", qb).await;
    }
    for chunk in split(&b.rewards) {
        let mut qb = QueryBuilder::new("INSERT INTO pm_rewards (ts, run_id, condition_id, adj_mid, our_q, crowd_q, share, usd) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Reward { ts, cond, adj_mid, our_q, crowd_q, share, usd } = r {
                s.push_bind(*ts).push_bind(run_id.to_string()).push_bind(cond.clone()).push_bind(*adj_mid).push_bind(*our_q).push_bind(*crowd_q).push_bind(*share).push_bind(*usd);
            }
        });
        exec(pool, "pm_rewards", qb).await;
    }
    for chunk in split(&b.events) {
        let mut qb = QueryBuilder::new("INSERT INTO pm_risk_events (ts, run_id, condition_id, kind, detail) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Event { ts, cond, kind, detail } = r {
                s.push_bind(*ts).push_bind(run_id.to_string()).push_bind(cond.clone()).push_bind(kind.clone()).push_bind(detail.clone());
            }
        });
        exec(pool, "pm_risk_events", qb).await;
    }
    for chunk in split(&b.pnl) {
        let mut qb = QueryBuilder::new("INSERT INTO pm_pnl (ts, run_id, condition_id, mid, inventory, cash, trade_pnl, rewards_usd, worst_loss) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Pnl { ts, cond, mid, inventory, cash, trade_pnl, rewards_usd, worst_loss } = r {
                s.push_bind(*ts)
                    .push_bind(run_id.to_string())
                    .push_bind(cond.clone())
                    .push_bind(*mid)
                    .push_bind(*inventory)
                    .push_bind(*cash)
                    .push_bind(*trade_pnl)
                    .push_bind(*rewards_usd)
                    .push_bind(*worst_loss);
            }
        });
        exec(pool, "pm_pnl", qb).await;
    }
    keep
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;
    use crate::polymarket::connector::Resolution;
    use crate::polymarket::engine::{Engine, EngineConfig};

    #[test]
    fn schema_is_the_migration_file_and_idempotent() {
        assert!(SCHEMA.contains("CREATE TABLE IF NOT EXISTS pm_fills"));
        // Every DDL statement must be re-runnable (pm_bot applies it on each start).
        for line in SCHEMA.lines().map(str::trim) {
            if line.starts_with("CREATE TABLE") || line.starts_with("CREATE INDEX") {
                assert!(line.contains("IF NOT EXISTS"), "{line}");
            }
            if line.starts_with("SELECT create_hypertable") || line.starts_with("SELECT add_retention_policy") {
                assert!(line.contains("if_not_exists => TRUE"), "{line}");
            }
        }
    }

    #[test]
    fn positions_schema_is_the_migration_file_and_idempotent() {
        assert!(SCHEMA_POSITIONS.contains("CREATE TABLE IF NOT EXISTS pm_positions"));
        assert!(SCHEMA_POSITIONS.contains("condition_id TEXT             PRIMARY KEY"), "one row per market (the upsert key)");
        for line in SCHEMA_POSITIONS.lines().map(str::trim) {
            if line.starts_with("CREATE") {
                assert!(line.contains("IF NOT EXISTS"), "{line}");
            }
        }
    }

    #[test]
    fn a_flush_keeps_the_last_position_per_market() {
        let mut b = Batch::default();
        let p = |inv: i64| Position { inv: Decimal::from(inv), cost: Decimal::from(inv.abs()), cash: Decimal::ZERO };
        for (cond, inv) in [("a", 1), ("b", 5), ("a", 2), ("a", -3)] {
            b.push(Row::Position { ts: Utc::now(), cond: cond.into(), position: p(inv) });
        }
        assert!(!b.is_empty());
        // One upsert per market: a second row for the same key in one statement would be an error anyway.
        assert_eq!(b.positions.len(), 2);
        assert_eq!(b.positions["a"].1, p(-3));
        assert_eq!(b.positions["b"].1, p(5));
    }

    /// Scratch database only: `ST_TEST_DATABASE_URL=postgres://...` (`TimescaleDB`).
    async fn scratch_pool() -> PgPool {
        static SCHEMA_APPLIED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
        let url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.expect("scratch database");
        SCHEMA_APPLIED
            .get_or_init(|| async { ensure_schema(&pool).await.expect("schema") })
            .await;
        pool
    }

    /// A market id of its own per test run: the scratch database may be reused.
    fn unique_market(tag: &str) -> PmMarket {
        let cond = format!("{tag}-{}", Utc::now().timestamp_nanos_opt().unwrap_or_default());
        PmMarket {
            yes_token: format!("{cond}-y"),
            no_token: format!("{cond}-n"),
            condition_id: cond,
            question: "Will it?".into(),
            slug: "will-it".into(),
            outcomes: ["Yes".into(), "No".into()],
            tick: Decimal::new(1, 2),
            min_order_size: Decimal::from(5),
            rewards: RewardParams { rate_per_day: 100.0, min_size: Decimal::from(100), max_spread_c: Decimal::from(3) },
            end_date: None,
            price: 0.5,
            volume_24h: 0.0,
            competitiveness: 0.0,
            one_day_change: 0.0,
        }
    }

    fn book_row(ts: DateTime<Utc>, cond: &str, bid_cents: i64, ask_cents: i64) -> Row {
        let lv = |c: i64| vec![(Decimal::new(c, 2), Decimal::from(300))];
        Row::Book { ts, cond: cond.into(), bids: lv(bid_cents), asks: lv(ask_cents) }
    }

    fn restored(all: Carried, cond: &str) -> Restored {
        all.held.into_iter().find(|r| r.market.condition_id == cond).expect("restored market")
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn a_restored_market_carries_the_last_recorded_mid() {
        let pool = scratch_pool().await;
        let marked = unique_market("mid");
        let unmarked = unique_market("nomid");
        let now = Utc::now();
        let position = Position { inv: Decimal::from(-70), cost: Decimal::new(343, 1), cash: Decimal::new(363, 1) };
        let mut b = Batch::default();
        for m in [&marked, &unmarked] {
            b.push(Row::Market(Box::new(m.clone())));
            b.push(Row::Position { ts: now, cond: m.condition_id.clone(), position });
        }
        b.push(book_row(now - chrono::Duration::minutes(2), &marked.condition_id, 29, 31));
        b.push(book_row(now - chrono::Duration::minutes(1), &marked.condition_id, 39, 41));
        // A later one-sided book has no mid: the last two-sided one stands.
        b.push(Row::Book { ts: now, cond: marked.condition_id.clone(), bids: Vec::new(), asks: Vec::new() });
        flush(&pool, "test", b).await;
        let all = load_positions(&pool).await.expect("positions");
        let got = restored(all.clone(), &marked.condition_id);
        assert_eq!((got.position, got.mid), (position, Some(Decimal::new(40, 2))));
        assert_eq!(restored(all, &unmarked.condition_id).mid, None);
    }

    /// PM-05: the market row was never written; the position must come back, not be dropped.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn a_position_without_a_market_row_is_read_as_unlisted() {
        let pool = scratch_pool().await;
        let m = unique_market("unlisted");
        let cond = m.condition_id.clone();
        let position = Position { inv: Decimal::from(-70), cost: Decimal::new(343, 1), cash: Decimal::new(363, 1) };
        let mut b = Batch::default();
        b.push(Row::Position { ts: Utc::now(), cond: cond.clone(), position });
        flush(&pool, "test", b).await;
        let all = load_positions(&pool).await.expect("positions");
        assert_eq!(all.unlisted.get(&cond), Some(&position));
        assert!(all.held.iter().all(|r| r.market.condition_id != cond));
        // Its market row arrives with the next selection: from then on it is restored like any other.
        let mut b = Batch::default();
        b.push(Row::Market(Box::new(m)));
        flush(&pool, "test", b).await;
        let all = load_positions(&pool).await.expect("positions");
        assert!(!all.unlisted.contains_key(&cond));
        assert_eq!(restored(all, &cond).position, position);
    }

    /// OPS-02: a position that cannot be read must stop the start, not give an empty list.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn prepare_fails_when_the_carried_positions_cannot_be_read() {
        scratch_pool().await;
        let url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        // One connection and an open transaction: the unreadable row is rolled back, other tests never see it.
        let pool = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect(&url).await.expect("scratch database");
        let m = unique_market("unreadable");
        sqlx::raw_sql("BEGIN").execute(&pool).await.expect("begin");
        // Not through `flush`: its own COMMIT would end the transaction opened above.
        assert!(write_markets(&pool, BTreeMap::from([(m.condition_id.clone(), m.clone())])).await.is_empty());
        sqlx::query("INSERT INTO pm_positions (condition_id, inv, cost, cash, run_id, updated_at) VALUES ($1, 1, 0, 0, 'test', now())")
            .bind(&m.condition_id)
            .execute(&pool)
            .await
            .expect("insert");
        let read = prepare(&pool).await.expect("a readable position");
        assert_eq!(restored(read, &m.condition_id).position.inv, Decimal::ONE);
        // `NaN` is a valid NUMERIC that does not fit a `Decimal`.
        sqlx::query("UPDATE pm_markets SET tick = 'NaN' WHERE condition_id = $1").bind(&m.condition_id).execute(&pool).await.expect("update");
        let unreadable = prepare(&pool).await;
        sqlx::raw_sql("ROLLBACK").execute(&pool).await.expect("rollback");
        assert!(unreadable.is_err(), "{unreadable:?}");
    }

    /// A database that is not there: every acquire fails quickly.
    fn no_database() -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://u:p@127.0.0.1:1/x")
            .expect("url")
    }

    fn fill_row(cond: &str) -> Row {
        Row::Fill { ts: Utc::now(), cond: cond.into(), side: "bid", price: Decimal::new(4, 1), size: Decimal::ONE, through: false, mid: None }
    }

    fn position_row(cond: &str, inv: i64) -> Row {
        Row::Position { ts: Utc::now(), cond: cond.into(), position: Position { inv: Decimal::from(inv), ..Position::default() } }
    }

    #[tokio::test]
    async fn a_failed_flush_keeps_the_markets_and_positions_and_drops_the_rest() {
        let m = unique_market("kept");
        let cond = m.condition_id.clone();
        let mut b = Batch::default();
        b.push(Row::Market(Box::new(m)));
        b.push(position_row(&cond, 7));
        b.push(fill_row(&cond));
        b.push(Row::Event { ts: Utc::now(), cond: cond.clone(), kind: "jump".into(), detail: String::new() });
        let mut kept = flush(&no_database(), "test", b).await;
        assert!(kept.markets.contains_key(&cond));
        assert_eq!(kept.positions[&cond].1.inv, Decimal::from(7));
        assert!(kept.fills.is_empty() && kept.events.is_empty());
        // The position closed meanwhile: the newer row wins, the old one must not come back.
        kept.push(position_row(&cond, 0));
        assert_eq!((kept.positions.len(), kept.positions[&cond].1.inv), (1, Decimal::ZERO));
    }

    #[tokio::test]
    async fn the_writer_gives_up_after_a_few_tries_when_it_stops_without_a_database() {
        let (tx, rx) = mpsc::channel(8);
        tx.send(position_row("c", 1)).await.expect("send");
        drop(tx);
        tokio::time::timeout(Duration::from_secs(8), run_writer(no_database(), "test".into(), rx)).await.expect("writer stops");
    }

    async fn count(pool: &PgPool, table: &str, cond: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE condition_id = $1"))
            .bind(cond)
            .fetch_one(pool)
            .await
            .expect("count")
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn a_position_that_could_not_be_written_is_written_by_the_next_flush() {
        let pool = scratch_pool().await;
        let m = unique_market("retried");
        let cond = m.condition_id.clone();
        let mut b = Batch::default();
        b.push(Row::Market(Box::new(m)));
        b.push(position_row(&cond, 7));
        let kept = flush(&no_database(), "test", b).await;
        let left = flush(&pool, "test", kept).await;
        assert!(left.is_empty());
        assert_eq!(restored(load_positions(&pool).await.expect("positions"), &cond).position.inv, Decimal::from(7));
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn fills_and_positions_are_written_together_or_not_at_all() {
        let pool = scratch_pool().await;
        let cond = unique_market("atomic").condition_id;
        let mut b = Batch::default();
        b.push(fill_row(&cond));
        // Postgres refuses a NUL byte in TEXT: the position upsert fails after the fills went in.
        b.push(position_row("bad\0", 1));
        let kept = flush(&pool, "test", b).await;
        assert_eq!(count(&pool, "pm_fills", &cond).await, 0);
        assert!(kept.positions.contains_key("bad\0"));
        let mut b = Batch::default();
        b.push(fill_row(&cond));
        b.push(position_row(&cond, 1));
        assert!(flush(&pool, "test", b).await.is_empty());
        assert_eq!((count(&pool, "pm_fills", &cond).await, count(&pool, "pm_positions", &cond).await), (1, 1));
    }

    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn the_trend_history_is_one_adjusted_mid_per_minute() {
        let pool = scratch_pool().await;
        let m = unique_market("trend");
        let cond = m.condition_id.clone();
        // A whole minute, so that two snapshots 20 s apart share it.
        let minute = Utc.timestamp_opt(Utc::now().timestamp() / 60 * 60, 0).single().expect("time");
        let at = |s: i64| minute + chrono::Duration::seconds(s);
        let mut b = Batch::default();
        b.push(Row::Market(Box::new(m)));
        b.push(book_row(at(-3600), &cond, 9, 11));
        b.push(book_row(at(-600), &cond, 29, 31));
        b.push(book_row(at(-580), &cond, 59, 61));
        // The best bid is below `min_size` (100): the adjusted mid skips it, as the live guard does.
        let lv = |v: &[(i64, i64)]| v.iter().map(|(c, q)| (Decimal::new(*c, 2), Decimal::from(*q))).collect::<Vec<_>>();
        b.push(Row::Book { ts: at(-60), cond: cond.clone(), bids: lv(&[(45, 10), (39, 300)]), asks: lv(&[(47, 300)]) });
        flush(&pool, "test", b).await;
        let got = load_trend(&pool, at(-1800)).await.expect("trend");
        assert_eq!(got[&cond], vec![(at(-600).timestamp_millis(), 0.30), (at(-60).timestamp_millis(), 0.43)]);
    }

    /// PM-06: the rewards that belong to a stored position are those since the selection last started its market afresh
    /// (`cash` starts at 0 there). A restart, also through the PM-05 wait for the listing, does not start it afresh.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn the_rewards_of_a_position_are_read_since_its_market_was_last_started_afresh() {
        let pool = scratch_pool().await;
        let m = unique_market("rewards");
        let cond = m.condition_id.clone();
        let other = unique_market("rewards-other").condition_id;
        let now = Utc::now();
        let at = |min: i64| now - chrono::Duration::minutes(min);
        let event = |min, cond: &str, kind: &str| Row::Event { ts: at(min), cond: cond.into(), kind: kind.into(), detail: String::new() };
        let reward = |min, cond: &str, usd| Row::Reward { ts: at(min), cond: cond.into(), adj_mid: 0.5, our_q: 1.0, crowd_q: 1.0, share: 0.5, usd };
        let position = Position { inv: Decimal::from(-70), cost: Decimal::new(343, 1), cash: Decimal::new(363, 1) };
        let mut b = Batch::default();
        b.push(Row::Market(Box::new(m)));
        b.push(Row::Position { ts: now, cond: cond.clone(), position });
        b.push(Row::Position { ts: now, cond: other.clone(), position });
        // An earlier episode that ended flat: its cash is gone, so are its rewards.
        b.push(event(60, &cond, "selected"));
        b.push(reward(59, &cond, 1.0));
        b.push(event(50, &cond, "selected"));
        b.push(reward(49, &cond, 2.0));
        b.push(event(40, &cond, "restored"));
        b.push(reward(39, &cond, 4.0));
        b.push(event(30, &cond, "selected"));
        b.push(event(30, &cond, "restored"));
        b.push(reward(29, &cond, 8.0));
        // No selection on record: every reward of the market.
        b.push(reward(20, &other, 16.0));
        flush(&pool, "test", b).await;
        let all = load_positions(&pool).await.expect("positions");
        let got = |c: &str| all.rewards.get(c).copied().unwrap_or(f64::NAN);
        assert!((got(&cond) - 14.0).abs() < 1e-9, "{}", got(&cond));
        assert!((got(&other) - 16.0).abs() < 1e-9, "{}", got(&other));
    }

    /// PM-07: after a settlement the next start does not bring the position back, and a later position in the same
    /// market starts with its own rewards.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn a_settled_position_does_not_come_back_after_a_restart() {
        let pool = scratch_pool().await;
        let m = unique_market("settled");
        let cond = m.condition_id.clone();
        let now = Utc::now();
        let at = |min: i64| now - chrono::Duration::minutes(min);
        let event = |min, kind: &str| Row::Event { ts: at(min), cond: cond.clone(), kind: kind.into(), detail: String::new() };
        let reward = |min, usd| Row::Reward { ts: at(min), cond: cond.clone(), adj_mid: 0.5, our_q: 1.0, crowd_q: 1.0, share: 0.5, usd };
        let position = Position { inv: Decimal::from(-70), cost: Decimal::new(343, 1), cash: Decimal::new(363, 1) };
        let mut b = Batch::default();
        b.push(Row::Market(Box::new(m.clone())));
        b.push(Row::Position { ts: at(10), cond: cond.clone(), position });
        b.push(event(60, "selected"));
        b.push(reward(59, 4.0));
        flush(&pool, "a", b).await;

        // The next run restores it and hears that the market resolved.
        let mut carried = load_positions(&pool).await.expect("positions");
        carried.held.retain(|r| r.market.condition_id == cond);
        assert_eq!(carried.held.len(), 1);
        let (tx, mut rx) = mpsc::channel(100);
        let (state_tx, _state) = tokio::sync::watch::channel(std::sync::Arc::default());
        let out = tokio::sync::broadcast::channel(8).0;
        let assets = tokio::sync::watch::channel(Vec::new()).0;
        let mut e = Engine::new(EngineConfig::default(), "b".into(), Some(tx), state_tx, out, assets);
        e.seed_rewards(carried.rewards);
        e.restore(carried.held);
        let tokens = vec![m.yes_token.clone(), m.no_token.clone()];
        let result = Resolution::Resolved { yes_pays: Decimal::ZERO, disputed: false, tokens };
        e.apply_resolutions(&[(cond.clone(), result)], now.timestamp_millis());
        let mut b = Batch::default();
        while let Ok(r) = rx.try_recv() {
            b.push(r);
        }
        // The database is away at first: the settlement is kept and written by the next flush.
        let kept = flush(&no_database(), "b", b).await;
        assert_eq!((kept.settled.len(), kept.positions.len()), (1, 1));
        assert!(flush(&pool, "b", kept).await.is_empty());
        let events: i64 = sqlx::query_scalar("SELECT count(*) FROM pm_risk_events WHERE condition_id = $1 AND kind = 'settled'")
            .bind(&cond)
            .fetch_one(&pool)
            .await
            .expect("count");
        assert_eq!(events, 1);

        let after = load_positions(&pool).await.expect("positions");
        assert!(after.held.iter().all(|r| r.market.condition_id != cond));
        assert!(!after.unlisted.contains_key(&cond) && !after.rewards.contains_key(&cond));
        let (inv, cash): (Decimal, Decimal) = sqlx::query_as("SELECT inv, cash FROM pm_positions WHERE condition_id = $1").bind(&cond).fetch_one(&pool).await.expect("row");
        assert_eq!((inv, cash), (Decimal::ZERO, Decimal::new(363, 1)));
        assert_eq!(count(&pool, "pm_pnl", &cond).await, 1);

        // Picked up afresh one day and holding again: only the rewards since then.
        let later = |min: i64| now + chrono::Duration::minutes(min);
        let mut b = Batch::default();
        b.push(Row::Event { ts: later(1), cond: cond.clone(), kind: "selected".into(), detail: String::new() });
        b.push(Row::Reward { ts: later(2), cond: cond.clone(), adj_mid: 0.5, our_q: 1.0, crowd_q: 1.0, share: 0.5, usd: 1.5 });
        b.push(Row::Position { ts: later(3), cond: cond.clone(), position });
        flush(&pool, "c", b).await;
        let again = load_positions(&pool).await.expect("positions");
        assert!((again.rewards[&cond] - 1.5).abs() < 1e-9, "{}", again.rewards[&cond]);
    }

    #[test]
    fn batch_routes_rows_by_table() {
        let mut b = Batch::default();
        assert!(b.is_empty());
        b.push(Row::Event { ts: Utc::now(), cond: "c".into(), kind: "jump".into(), detail: String::new() });
        b.push(Row::Reward { ts: Utc::now(), cond: "c".into(), adj_mid: 0.5, our_q: 1.0, crowd_q: 2.0, share: 0.33, usd: 0.1 });
        assert_eq!((b.events.len(), b.rewards.len(), b.fills.len()), (1, 1, 0));
        assert!(!b.is_empty());
    }
}
