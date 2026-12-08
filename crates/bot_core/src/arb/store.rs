//! `TimescaleDB` storage for `arb_bot`: schema bootstrap (migration 020 via raw
//! SQL, idempotent) and a batched writer. A failed flush is logged and dropped
//! (paper analytics; the engine never blocks on the database).

use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, QueryBuilder};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// Same file the sqlx migrator embeds for `mm_bot` (idempotent, see its header).
const SCHEMA: &str = include_str!("../../../../migrations/20260101000020_arbitrage.up.sql");
const FLUSH_EVERY: Duration = Duration::from_secs(2);
const CHUNK: usize = 1000;

/// Applies the S6-ARB schema (idempotent).
///
/// # Errors
/// On any SQL error.
pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SCHEMA).execute(pool).await.map(|_| ())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Minute {
        ts: DateTime<Utc>,
        kind: &'static str,
        route: String,
        ticks: i32,
        pos: i32,
        zero_pos: i32,
        max_gross: f64,
        max_net: f64,
        mean_net: f64,
        mean_zero: f64,
    },
    Trade {
        ts: DateTime<Utc>,
        kind: &'static str,
        route: String,
        fee_case: &'static str,
        notional_usd: f64,
        signal_gross_bps: f64,
        signal_edge_bps: f64,
        outcome_gross_bps: Option<f64>,
        outcome_net_bps: Option<f64>,
        pnl_usd: Option<f64>,
        delay_ms: i32,
    },
    Opp {
        ts: DateTime<Utc>,
        kind: &'static str,
        route: String,
        fee_case: &'static str,
        duration_ms: i32,
        first_bps: f64,
        peak_bps: f64,
        notional_usd: f64,
    },
    Funding {
        ts: DateTime<Utc>,
        venue: &'static str,
        coin: String,
        predicted_rate: Option<f64>,
        mark: Option<f64>,
        index_px: Option<f64>,
        basis_bps: Option<f64>,
        predicted_apr_pct: Option<f64>,
        carry_now_apr_pct: Option<f64>,
    },
}

#[derive(Default)]
struct Batch {
    minutes: Vec<Row>,
    trades: Vec<Row>,
    opps: Vec<Row>,
    funding: Vec<Row>,
}

impl Batch {
    fn push(&mut self, r: Row) {
        match r {
            Row::Minute { .. } => self.minutes.push(r),
            Row::Trade { .. } => self.trades.push(r),
            Row::Opp { .. } => self.opps.push(r),
            Row::Funding { .. } => self.funding.push(r),
        }
    }

    fn is_empty(&self) -> bool {
        self.minutes.is_empty() && self.trades.is_empty() && self.opps.is_empty() && self.funding.is_empty()
    }
}

/// Drains `rx` into the database every [`FLUSH_EVERY`] until the sender drops.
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
                    info!("arb store writer stopped");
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
        warn!(table = what, error = %err, "arb store insert failed; rows dropped");
    }
}

async fn flush(pool: &PgPool, run_id: &str, b: Batch) {
    for chunk in b.minutes.chunks(CHUNK) {
        let mut qb =
            QueryBuilder::new("INSERT INTO arb_route_minute (ts, run_id, kind, route, ticks, pos, zero_pos, max_gross, max_net, mean_net, mean_zero) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Minute { ts, kind, route, ticks, pos, zero_pos, max_gross, max_net, mean_net, mean_zero } = r {
                s.push_bind(*ts)
                    .push_bind(run_id.to_string())
                    .push_bind(*kind)
                    .push_bind(route.clone())
                    .push_bind(*ticks)
                    .push_bind(*pos)
                    .push_bind(*zero_pos)
                    .push_bind(*max_gross)
                    .push_bind(*max_net)
                    .push_bind(*mean_net)
                    .push_bind(*mean_zero);
            }
        });
        exec(pool, "arb_route_minute", qb).await;
    }
    for chunk in b.trades.chunks(CHUNK) {
        let mut qb = QueryBuilder::new(
            "INSERT INTO arb_would_trades (ts, run_id, kind, route, fee_case, notional_usd, signal_gross_bps, signal_edge_bps,
               outcome_gross_bps, outcome_net_bps, pnl_usd, delay_ms) ",
        );
        qb.push_values(chunk, |mut s, r| {
            if let Row::Trade {
                ts,
                kind,
                route,
                fee_case,
                notional_usd,
                signal_gross_bps,
                signal_edge_bps,
                outcome_gross_bps,
                outcome_net_bps,
                pnl_usd,
                delay_ms,
            } = r
            {
                s.push_bind(*ts)
                    .push_bind(run_id.to_string())
                    .push_bind(*kind)
                    .push_bind(route.clone())
                    .push_bind(*fee_case)
                    .push_bind(*notional_usd)
                    .push_bind(*signal_gross_bps)
                    .push_bind(*signal_edge_bps)
                    .push_bind(*outcome_gross_bps)
                    .push_bind(*outcome_net_bps)
                    .push_bind(*pnl_usd)
                    .push_bind(*delay_ms);
            }
        });
        exec(pool, "arb_would_trades", qb).await;
    }
    for chunk in b.opps.chunks(CHUNK) {
        let mut qb = QueryBuilder::new("INSERT INTO arb_opps (ts, run_id, kind, route, fee_case, duration_ms, first_bps, peak_bps, notional_usd) ");
        qb.push_values(chunk, |mut s, r| {
            if let Row::Opp { ts, kind, route, fee_case, duration_ms, first_bps, peak_bps, notional_usd } = r {
                s.push_bind(*ts)
                    .push_bind(run_id.to_string())
                    .push_bind(*kind)
                    .push_bind(route.clone())
                    .push_bind(*fee_case)
                    .push_bind(*duration_ms)
                    .push_bind(*first_bps)
                    .push_bind(*peak_bps)
                    .push_bind(*notional_usd);
            }
        });
        exec(pool, "arb_opps", qb).await;
    }
    for chunk in b.funding.chunks(CHUNK) {
        let mut qb = QueryBuilder::new(
            "INSERT INTO arb_funding (ts, run_id, venue, coin, predicted_rate, mark, index_px, basis_bps, predicted_apr_pct, carry_now_apr_pct) ",
        );
        qb.push_values(chunk, |mut s, r| {
            if let Row::Funding { ts, venue, coin, predicted_rate, mark, index_px, basis_bps, predicted_apr_pct, carry_now_apr_pct } = r {
                s.push_bind(*ts)
                    .push_bind(run_id.to_string())
                    .push_bind(*venue)
                    .push_bind(coin.clone())
                    .push_bind(*predicted_rate)
                    .push_bind(*mark)
                    .push_bind(*index_px)
                    .push_bind(*basis_bps)
                    .push_bind(*predicted_apr_pct)
                    .push_bind(*carry_now_apr_pct);
            }
        });
        exec(pool, "arb_funding", qb).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_is_the_migration_file_and_idempotent() {
        assert!(SCHEMA.contains("CREATE TABLE IF NOT EXISTS arb_would_trades"));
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
        b.push(Row::Opp {
            ts: Utc::now(),
            kind: "cross",
            route: "r".into(),
            fee_case: "zero_fee",
            duration_ms: 250,
            first_bps: 0.5,
            peak_bps: 1.0,
            notional_usd: 1000.0,
        });
        assert_eq!((b.opps.len(), b.trades.len()), (1, 0));
        assert!(!b.is_empty());
    }
}
