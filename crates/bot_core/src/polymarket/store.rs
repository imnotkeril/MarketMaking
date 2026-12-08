//! `TimescaleDB` storage for `pm_bot` (S5-D01): schema bootstrap and a batched
//! writer. The engine sends [`Row`]s on an mpsc channel; the writer flushes
//! every [`FLUSH_EVERY`] in one multi-row INSERT per table. A failed flush is
//! logged and dropped (paper data; the engine never blocks on the database).

use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::{PgPool, Postgres, QueryBuilder};
use tokio::sync::mpsc;
use tracing::{info, warn};

use super::types::PmMarket;

/// Same file the sqlx migrator embeds for `mm_bot` (idempotent, see its header).
const SCHEMA: &str = include_str!("../../../../migrations/20260101000018_polymarket.up.sql");
const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// Rows per INSERT (Postgres caps bind parameters at 65535).
const CHUNK: usize = 1000;

/// Applies the S5 schema (idempotent).
///
/// # Errors
/// On any SQL error.
pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SCHEMA).execute(pool).await.map(|_| ())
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
}

#[derive(Default)]
struct Batch {
    markets: Vec<PmMarket>,
    books: Vec<Row>,
    prints: Vec<Row>,
    quotes: Vec<Row>,
    fills: Vec<Row>,
    rewards: Vec<Row>,
    events: Vec<Row>,
    pnl: Vec<Row>,
}

impl Batch {
    fn push(&mut self, r: Row) {
        match r {
            Row::Market(m) => self.markets.push(*m),
            Row::Book { .. } => self.books.push(r),
            Row::Print { .. } => self.prints.push(r),
            Row::Quote { .. } => self.quotes.push(r),
            Row::Fill { .. } => self.fills.push(r),
            Row::Reward { .. } => self.rewards.push(r),
            Row::Event { .. } => self.events.push(r),
            Row::Pnl { .. } => self.pnl.push(r),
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
    }
}

/// Runs the writer until the channel closes (then flushes what is left).
pub async fn run_writer(pool: PgPool, run_id: String, mut rx: mpsc::Receiver<Row>) {
    let mut batch = Batch::default();
    let mut tick = tokio::time::interval(FLUSH_EVERY);
    loop {
        tokio::select! {
            r = rx.recv() => {
                if let Some(r) = r {
                    batch.push(r);
                } else {
                    flush(&pool, &run_id, std::mem::take(&mut batch)).await;
                    info!("pm store writer stopped");
                    return;
                }
            }
            _ = tick.tick() => {
                if !batch.is_empty() {
                    flush(&pool, &run_id, std::mem::take(&mut batch)).await;
                }
            }
        }
    }
}

async fn exec(pool: &PgPool, what: &str, mut qb: QueryBuilder<'_, Postgres>) {
    if let Err(err) = qb.build().execute(pool).await {
        warn!(table = what, error = %err, "pm store insert failed; rows dropped");
    }
}

fn split<T>(v: &[T]) -> impl Iterator<Item = &[T]> {
    v.chunks(CHUNK)
}

#[allow(clippy::too_many_lines)]
async fn flush(pool: &PgPool, run_id: &str, b: Batch) {
    for m in &b.markets {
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
        if let Err(err) = q.execute(pool).await {
            warn!(error = %err, "pm_markets upsert failed");
        }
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
    for chunk in split(&b.fills) {
        let mut qb = QueryBuilder::new("INSERT INTO pm_fills (ts, run_id, condition_id, side, price, size, through, mid) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Fill { ts, cond, side, price, size, through, mid } = r {
                s.push_bind(*ts).push_bind(run_id.to_string()).push_bind(cond.clone()).push_bind(*side).push_bind(*price).push_bind(*size).push_bind(*through).push_bind(*mid);
            }
        });
        exec(pool, "pm_fills", qb).await;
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn batch_routes_rows_by_table() {
        let mut b = Batch::default();
        assert!(b.is_empty());
        b.push(Row::Event { ts: Utc::now(), cond: "c".into(), kind: "jump".into(), detail: String::new() });
        b.push(Row::Reward { ts: Utc::now(), cond: "c".into(), adj_mid: 0.5, our_q: 1.0, crowd_q: 2.0, share: 0.33, usd: 0.1 });
        assert_eq!((b.events.len(), b.rewards.len(), b.fills.len()), (1, 1, 0));
        assert!(!b.is_empty());
    }
}
