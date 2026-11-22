//! State restoration on restart: today's (UTC) persisted fills for this
//! symbol are replayed through the same accounting used live
//! ([`RiskManager::on_fill`]) so position, realized P&L and fees survive a
//! process restart. Both `RiskManager` instances (router + risk publisher)
//! are fed the identical list, so they agree on position.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{Fill, Side, Venue};
use sqlx::{PgPool, Row};

use crate::risk::RiskManager;

/// Per-venue counters derived from the restored fills (seeds the dashboard
/// aggregator's "today" statistics).
#[derive(Debug, Clone, Default)]
pub struct FillTotals {
    pub fills_today: u64,
    pub fills_per_venue: HashMap<Venue, u64>,
    pub fees_per_venue: HashMap<Venue, Decimal>,
}

/// Replays `fills` (oldest first) through `risk`. The mid at fill time is not
/// persisted, so the fill price is used (spread-capture attribution of
/// restored fills is therefore zero; position/realized/fees are exact).
pub fn replay_fills(risk: &mut RiskManager, fills: &[Fill]) {
    for fill in fills {
        risk.on_fill(fill, fill.price);
    }
}

/// Counts fills and sums fees per venue.
#[must_use]
pub fn summarize_fills(fills: &[Fill]) -> FillTotals {
    let mut totals = FillTotals::default();
    for fill in fills {
        totals.fills_today += 1;
        *totals.fills_per_venue.entry(fill.venue).or_insert(0) += 1;
        *totals.fees_per_venue.entry(fill.venue).or_insert(Decimal::ZERO) += fill.fee;
    }
    totals
}

/// UTC midnight of the current day.
#[must_use]
pub fn utc_midnight(now: DateTime<Utc>) -> DateTime<Utc> {
    now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc()
}

fn parse_venue(s: &str) -> Option<Venue> {
    match s.to_ascii_lowercase().as_str() {
        "binance" => Some(Venue::Binance),
        "coinbase" => Some(Venue::Coinbase),
        "kraken" => Some(Venue::Kraken),
        _ => None,
    }
}

fn parse_side(s: &str) -> Option<Side> {
    match s.to_ascii_uppercase().as_str() {
        "BUY" => Some(Side::Buy),
        "SELL" => Some(Side::Sell),
        _ => None,
    }
}

/// Loads this symbol's fills since UTC midnight, oldest first. Rows with an
/// unknown venue/side are skipped.
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the query fails.
pub async fn load_todays_fills(pool: &PgPool, symbol: &str) -> Result<Vec<Fill>, sqlx::Error> {
    let since = utc_midnight(Utc::now());
    let rows = sqlx::query(
        "SELECT fill_id, venue, side, size, price, fee, pnl, order_id, ts \
         FROM fills WHERE symbol = $1 AND ts >= $2 ORDER BY ts ASC",
    )
    .bind(symbol)
    .bind(since)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let venue: String = r.try_get("venue")?;
        let side: String = r.try_get("side")?;
        let (Some(venue), Some(side)) = (parse_venue(&venue), parse_side(&side)) else {
            continue;
        };
        out.push(Fill {
            fill_id: r.try_get("fill_id")?,
            venue,
            side,
            size: r.try_get("size")?,
            price: r.try_get("price")?,
            fee: r.try_get("fee")?,
            pnl: r.try_get::<Option<Decimal>, _>("pnl")?,
            order_id: r.try_get("order_id")?,
            timestamp: r.try_get("ts")?,
        });
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use rust_decimal_macros::dec;

    use super::*;
    use crate::risk::{KillSwitch, RiskLimitsConfig};

    fn manager() -> RiskManager {
        RiskManager::new(
            RiskLimitsConfig {
                max_position_eth: dec!(10),
                daily_loss_limit_usd: dec!(1000),
                max_drawdown_pct: 0.5,
                stale_threshold_ms: 500,
                capital_usd: dec!(10000),
            },
            KillSwitch::new(Arc::new(AtomicBool::new(false))),
        )
    }

    fn fill(id: &str, venue: Venue, side: Side, size: Decimal, price: Decimal, fee: Decimal) -> Fill {
        Fill {
            fill_id: id.to_string(),
            venue,
            side,
            size,
            price,
            fee,
            pnl: None,
            order_id: format!("o-{id}"),
            timestamp: Utc::now(),
        }
    }

    #[test]
    fn replay_restores_position_realized_and_fees() {
        let fills = vec![
            fill("1", Venue::Binance, Side::Buy, dec!(2), dec!(2000), dec!(0.4)),
            fill("2", Venue::Kraken, Side::Sell, dec!(1), dec!(2010), dec!(0.2)),
        ];
        let mut risk = manager();
        replay_fills(&mut risk, &fills);

        let pos = risk.position_snapshot();
        assert_eq!(pos.net_eth, dec!(1));
        let pnl = risk.pnl_snapshot(dec!(2000));
        assert_eq!(pnl.realized, dec!(10));
        assert_eq!(pnl.fees_paid, dec!(0.6));
    }

    #[test]
    fn two_managers_replayed_identically_agree() {
        let fills = vec![
            fill("1", Venue::Binance, Side::Buy, dec!(1), dec!(100), dec!(0.1)),
            fill("2", Venue::Coinbase, Side::Sell, dec!(0.5), dec!(101), dec!(0.1)),
        ];
        let (mut a, mut b) = (manager(), manager());
        replay_fills(&mut a, &fills);
        replay_fills(&mut b, &fills);
        assert_eq!(a.position_snapshot().net_eth, b.position_snapshot().net_eth);
        assert_eq!(a.pnl_snapshot(dec!(100)).net, b.pnl_snapshot(dec!(100)).net);
    }

    #[test]
    fn replay_of_empty_list_is_noop() {
        let mut risk = manager();
        replay_fills(&mut risk, &[]);
        assert_eq!(risk.position_snapshot().net_eth, Decimal::ZERO);
    }

    #[test]
    fn summarize_counts_per_venue() {
        let fills = vec![
            fill("1", Venue::Binance, Side::Buy, dec!(1), dec!(100), dec!(0.1)),
            fill("2", Venue::Binance, Side::Sell, dec!(1), dec!(100), dec!(0.2)),
            fill("3", Venue::Kraken, Side::Buy, dec!(1), dec!(100), dec!(0.3)),
        ];
        let t = summarize_fills(&fills);
        assert_eq!(t.fills_today, 3);
        assert_eq!(t.fills_per_venue[&Venue::Binance], 2);
        assert_eq!(t.fees_per_venue[&Venue::Binance], dec!(0.3));
        assert_eq!(t.fees_per_venue[&Venue::Kraken], dec!(0.3));
    }

    #[test]
    fn parses_venue_and_side_case_insensitively() {
        assert_eq!(parse_venue("binance"), Some(Venue::Binance));
        assert_eq!(parse_venue("KRAKEN"), Some(Venue::Kraken));
        assert_eq!(parse_venue("x"), None);
        assert_eq!(parse_side("buy"), Some(Side::Buy));
        assert_eq!(parse_side("SELL"), Some(Side::Sell));
        assert_eq!(parse_side("?"), None);
    }

    #[test]
    fn utc_midnight_truncates_time() {
        let now = DateTime::parse_from_rfc3339("2026-11-20T13:45:10Z").unwrap().with_timezone(&Utc);
        assert_eq!(utc_midnight(now).to_rfc3339(), "2026-11-20T00:00:00+00:00");
    }
}
