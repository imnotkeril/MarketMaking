//! State restoration on restart: today's (UTC) persisted fills for this
//! symbol are replayed through the same accounting used live
//! ([`RiskManager::on_fill`]) so position, realized P&L and fees survive a
//! process restart. Both `RiskManager` instances (router + risk publisher)
//! are fed the identical list, so they agree on position.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{BotError, Fill, Side, Venue};
use sqlx::{PgPool, Row};

use crate::persistence::db::{self, Opened};
use crate::persistence::repositories::risk_state;
use crate::risk::manager::RiskBaselines;
use crate::risk::RiskManager;

/// Per-venue counters derived from the restored fills (seeds the dashboard
/// aggregator's "today" statistics).
#[derive(Debug, Clone, Default)]
pub struct FillTotals {
    pub fills_today: u64,
    pub fills_per_venue: HashMap<Venue, u64>,
    pub fees_per_venue: HashMap<Venue, Decimal>,
}

/// Replays `fills` (oldest first) through `risk`. The aggregated mid at fill
/// time is persisted since F-05 (`fills.mid_at_fill`); rows from before that
/// have none and fall back to the fill price (zero spread capture for them;
/// position/realized/fees are exact either way).
pub fn replay_fills(risk: &mut RiskManager, fills: &[Fill]) {
    for fill in fills {
        risk.on_fill(fill, fill_mid(fill, None));
    }
}

/// The mid a fill is accounted against (spread capture), shared by the live
/// router/publisher and the replay so a restart cannot move the number
/// (S1R-04): the persisted aggregated `mid_at_fill` first, then the fill
/// venue's own mid (live only; a replay has none), then the fill price.
#[must_use]
pub fn fill_mid(fill: &Fill, venue_mid: Option<Decimal>) -> Decimal {
    fill.mid_at_fill.or(venue_mid).unwrap_or(fill.price)
}

/// Persisted fills split at the UTC day boundary (R-10): everything before
/// midnight only seeds position/lots, today's fills also drive the daily
/// P&L window.
#[derive(Debug, Clone, Default)]
pub struct RestoredState {
    pub carryover: Vec<Fill>,
    pub today: Vec<Fill>,
    /// Persisted day-start / peak equity (R-22), if any.
    pub baselines: Option<RiskBaselines>,
}

impl RestoredState {
    /// Splits `all` (oldest first) at `midnight`.
    #[must_use]
    pub fn from_fills(all: Vec<Fill>, midnight: DateTime<Utc>) -> Self {
        let (carryover, today) = all.into_iter().partition(|f| f.timestamp < midnight);
        Self { carryover, today, baselines: None }
    }
}

/// Rebuilds `risk` from `state`: carried-over fills seed position and lots
/// only, the persisted baselines (R-22) restore the day start and peak, then
/// today's fills are replayed through the live accounting.
pub fn replay_state(risk: &mut RiskManager, state: &RestoredState) {
    risk.seed_carryover(&state.carryover);
    risk.restore_baselines(state.baselines.as_ref());
    replay_fills(risk, &state.today);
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

pub(crate) fn parse_venue(s: &str) -> Option<Venue> {
    match s.to_ascii_lowercase().as_str() {
        "binance" => Some(Venue::Binance),
        "coinbase" => Some(Venue::Coinbase),
        "kraken" => Some(Venue::Kraken),
        _ => None,
    }
}

pub(crate) fn parse_side(s: &str) -> Option<Side> {
    match s.to_ascii_uppercase().as_str() {
        "BUY" => Some(Side::Buy),
        "SELL" => Some(Side::Sell),
        _ => None,
    }
}

/// Arrival order (S1R-01): `seq` is assigned when the fill is persisted, which
/// is the order the FIFO tracker published (and stamped) them in. Ordering by
/// the exchange `ts` would not be deterministic: paper fills share a ts, and
/// venue clocks are not in arrival order.
pub(crate) const RESTORE_FILLS_SQL: &str = "SELECT fill_id, venue, side, size, price, fee,      round(pnl, 18) AS pnl, order_id, ts, mid_at_quote, mid_at_fill      FROM fills WHERE symbol = $1 ORDER BY seq ASC";

/// Loads this symbol's persisted fills (all days, oldest first) and splits
/// them at today's UTC midnight (R-10). Rows with an unknown venue/side are
/// skipped.
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the query fails.
pub async fn load_restored_state(pool: &PgPool, symbol: &str) -> Result<RestoredState, sqlx::Error> {
    let rows = sqlx::query(RESTORE_FILLS_SQL).bind(symbol).fetch_all(pool).await?;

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
            mid_at_quote: r.try_get::<Option<Decimal>, _>("mid_at_quote")?,
            mid_at_fill: r.try_get::<Option<Decimal>, _>("mid_at_fill")?,
        });
    }
    let mut state = RestoredState::from_fills(out, utc_midnight(Utc::now()));
    state.baselines = risk_state::load(pool, symbol).await?;
    Ok(state)
}

/// Opens the bot's database and loads the state to start from. Both are one
/// wait (OPS-02): until the fills can be read nothing starts, because a start
/// from zero position would quote against inventory it does not know. After a
/// long wait the bot starts halted ([`Opened::startup_kill`]).
///
/// # Errors
/// Configuration only, see [`db::open`].
pub async fn open_with_state(url: Option<&str>, api: (&str, u16), symbol: &str) -> Result<(Opened<RestoredState>, RestoredState), BotError> {
    let mut opened = db::open("mm_bot", url, api, |p| async move {
        db::migrate(&p).await.map_err(|e| e.to_string())?;
        load_restored_state(&p, symbol).await.map_err(|e| format!("loading the fills: {e}"))
    })
    .await?;
    let state = opened.prepared.take().unwrap_or_default();
    Ok((opened, state))
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use chrono::Duration;
    use rust_decimal_macros::dec;

    use super::*;
    use crate::risk::{KillSwitch, RiskLimitsConfig};

    fn manager() -> RiskManager {
        RiskManager::new(
            RiskLimitsConfig {
                capital_usd: dec!(10000),
                max_position_pct: dec!(1.0),
                daily_loss_pct: dec!(0.10),
                max_drawdown_pct: 0.5,
                stale_threshold_ms: 500,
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
            mid_at_quote: None,
            mid_at_fill: None,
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
    fn replay_uses_the_persisted_mid_at_fill_for_spread_capture() {
        // Buy 1 @ 1999 while the aggregated mid was 2000: spread capture is
        // (1999 - 2000) * +1 * 1 = -1 in the account's convention.
        let with_mid = Fill { mid_at_fill: Some(dec!(2000)), ..fill("1", Venue::Binance, Side::Buy, dec!(1), dec!(1999), dec!(0)) };
        let mut risk = manager();
        replay_fills(&mut risk, &[with_mid]);
        assert_eq!(risk.pnl_snapshot(dec!(2000)).spread_capture, dec!(-1));
    }

    #[test]
    fn replay_falls_back_to_the_fill_price_for_rows_without_a_mid() {
        let old_row = fill("1", Venue::Binance, Side::Buy, dec!(1), dec!(1999), dec!(0));
        assert_eq!(old_row.mid_at_fill, None);
        let mut risk = manager();
        replay_fills(&mut risk, &[old_row]);
        assert_eq!(risk.pnl_snapshot(dec!(2000)).spread_capture, Decimal::ZERO);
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

    /// OPS-02: a failed load of the fills after connecting started the bot from
    /// zero position. Hides the `fills` table, so the database must be a scratch
    /// one of its own: `MM_TEST_DATABASE_URL=postgres://...`.
    #[tokio::test]
    #[ignore = "needs a scratch TimescaleDB of its own (MM_TEST_DATABASE_URL)"]
    async fn should_not_start_from_zero_while_the_fills_cannot_be_loaded() {
        let url = std::env::var("MM_TEST_DATABASE_URL").expect("MM_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        db::migrate(&pool).await.unwrap();
        let symbol = format!("T{}/USDT", Utc::now().timestamp_micros());
        let id = format!("ops02-{symbol}");
        crate::persistence::repositories::fills::insert_batch(&pool, &symbol, &[fill(&id, Venue::Binance, Side::Buy, dec!(2), dec!(2000), dec!(0))])
            .await
            .unwrap();

        sqlx::query("ALTER TABLE fills RENAME TO fills_hidden").execute(&pool).await.unwrap();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let open = open_with_state(Some(&url), ("127.0.0.1", free), &symbol);
        tokio::pin!(open);
        let early = tokio::time::timeout(std::time::Duration::from_secs(12), &mut open).await;
        sqlx::query("ALTER TABLE fills_hidden RENAME TO fills").execute(&pool).await.unwrap();
        assert!(early.is_err(), "started with {} fills instead of waiting", early.unwrap().unwrap().1.today.len());

        let (opened, state) = tokio::time::timeout(std::time::Duration::from_secs(20), open).await.expect("goes on by itself").unwrap();
        let mut risk = manager();
        replay_state(&mut risk, &state);
        assert_eq!(risk.position_snapshot().net_eth, dec!(2));
        let kill = opened.startup_kill(None).expect("a late start is a halted start");
        assert!(kill.reason.contains("fills"), "{}", kill.reason);
    }

    #[test]
    fn utc_midnight_truncates_time() {
        let now = DateTime::parse_from_rfc3339("2026-11-20T13:45:10Z").unwrap().with_timezone(&Utc);
        assert_eq!(utc_midnight(now).to_rfc3339(), "2026-11-20T00:00:00+00:00");
    }

    fn fill_at(id: &str, side: Side, size: Decimal, price: Decimal, ts: DateTime<Utc>) -> Fill {
        Fill {
            timestamp: ts,
            ..fill(id, Venue::Binance, side, size, price, Decimal::ZERO)
        }
    }

    #[test]
    fn should_split_fills_at_midnight_when_building_state() {
        let midnight = utc_midnight(Utc::now());
        let all = vec![
            fill_at("old", Side::Buy, dec!(1), dec!(100), midnight - Duration::hours(3)),
            fill_at("edge", Side::Buy, dec!(1), dec!(100), midnight),
            fill_at("new", Side::Sell, dec!(1), dec!(100), midnight + Duration::hours(1)),
        ];
        let state = RestoredState::from_fills(all, midnight);
        assert_eq!(state.carryover.len(), 1);
        assert_eq!(state.carryover[0].fill_id, "old");
        assert_eq!(state.today.len(), 2);
        assert_eq!(state.today[0].fill_id, "edge");
    }

    #[test]
    fn should_restore_full_position_when_fills_span_midnight() {
        let midnight = utc_midnight(Utc::now());
        let all = vec![
            fill_at("a", Side::Buy, dec!(2), dec!(2000), midnight - Duration::hours(5)),
            fill_at("b", Side::Buy, dec!(1), dec!(2000), midnight + Duration::hours(1)),
        ];
        let mut risk = manager();
        replay_state(&mut risk, &RestoredState::from_fills(all, midnight));
        assert_eq!(risk.position_snapshot().net_eth, dec!(3));
    }

    #[test]
    fn should_keep_carryover_out_of_daily_pnl_window() {
        let midnight = utc_midnight(Utc::now());
        // Yesterday: bought 2 @ 2000 (fee 1) and sold 1 @ 2100 (realized +100).
        let all = vec![
            Fill {
                fee: dec!(1),
                ..fill_at("a", Side::Buy, dec!(2), dec!(2000), midnight - Duration::hours(5))
            },
            fill_at("b", Side::Sell, dec!(1), dec!(2100), midnight - Duration::hours(4)),
        ];
        let mut risk = manager();
        replay_state(&mut risk, &RestoredState::from_fills(all, midnight));
        let pnl = risk.pnl_snapshot(dec!(2000));
        assert_eq!(pnl.realized, Decimal::ZERO);
        assert_eq!(pnl.fees_paid, Decimal::ZERO);
        assert_eq!(risk.position_snapshot().net_eth, dec!(1));
        // Equity baseline is reset: carrying inventory marked at its cost is not a daily loss.
        assert_eq!(risk.equity(Decimal::ZERO), risk.equity(dec!(2000)));
    }

    #[test]
    fn should_count_realized_pnl_today_when_today_closes_a_carried_lot() {
        let midnight = utc_midnight(Utc::now());
        let all = vec![
            fill_at("a", Side::Buy, dec!(1), dec!(2000), midnight - Duration::hours(2)),
            fill_at("b", Side::Sell, dec!(1), dec!(2050), midnight + Duration::hours(1)),
        ];
        let mut risk = manager();
        replay_state(&mut risk, &RestoredState::from_fills(all, midnight));
        assert_eq!(risk.position_snapshot().net_eth, Decimal::ZERO);
        assert_eq!(risk.pnl_snapshot(dec!(2050)).realized, dec!(50));
    }

    /// R-22: the stored day start (carry at the midnight mark) is used, not
    /// the carry's cost; today's fills still count on top of it.
    #[test]
    fn should_use_the_stored_day_start_when_restoring_state() {
        let midnight = utc_midnight(Utc::now());
        // Carry 1 @ 2000; midnight mark 1900 -> day start 10000 - 2000 + 1900.
        let mut state = RestoredState::from_fills(
            vec![fill_at("a", Side::Buy, dec!(1), dec!(2000), midnight - Duration::hours(2))],
            midnight,
        );
        state.baselines = Some(RiskBaselines {
            day: Utc::now().date_naive(),
            day_start_equity: dec!(9900),
            peak_equity: dec!(10000),
            capital_usd: dec!(10000),
        });
        let mut risk = manager();
        replay_state(&mut risk, &state);
        assert_eq!(risk.daily_pnl(dec!(1890)), dec!(-10), "only today's move from the 1900 mark");
    }

    /// S1R-01: the persisted arrival sequence (not the exchange ts, which
    /// paper fills often share) orders the replay, so FIFO lots match in the
    /// order the live tracker stamped them.
    #[test]
    fn should_order_restored_fills_by_arrival_sequence() {
        let sql = RESTORE_FILLS_SQL.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(sql.ends_with("ORDER BY seq ASC"), "restore order: {sql}");
    }

    /// S1R-04: live accounting and the replay use the same spread reference:
    /// the persisted aggregated mid first, then the venue's own mid, then the
    /// fill price.
    #[test]
    fn should_use_the_same_spread_reference_live_and_on_replay() {
        let f = Fill { mid_at_fill: Some(dec!(2000)), ..fill("1", Venue::Binance, Side::Buy, dec!(1), dec!(1999), dec!(0)) };
        // Live: the venue's own book mid differs (2001) but the fill carries the aggregated mid.
        let live_mid = fill_mid(&f, Some(dec!(2001)));
        let mut live = manager();
        live.on_fill(&f, live_mid);
        let mut replayed = manager();
        replay_fills(&mut replayed, std::slice::from_ref(&f));
        assert_eq!(live.pnl_snapshot(dec!(2000)).spread_capture, replayed.pnl_snapshot(dec!(2000)).spread_capture);

        // Without a stamped mid the venue mid, then the price, is used.
        let bare = fill("2", Venue::Binance, Side::Buy, dec!(1), dec!(1999), dec!(0));
        assert_eq!(fill_mid(&bare, Some(dec!(2001))), dec!(2001));
        assert_eq!(fill_mid(&bare, None), dec!(1999));
    }
}
