//! Round trips from paper fills (F2-14 day stats, F2-15 journal).
//!
//! Per symbol, a trip opens when the position leaves zero and closes when it
//! returns to zero. Adds average the entry; reducing fills realize
//! `(exit - avg entry) x qty x contract size` with the sign of the position. A
//! fill that crosses zero (flip) is split: the closing part ends the trip, the
//! rest opens the next one at the same price; its fee is split pro rata. Fees
//! of every fill in the trip are summed, `net = gross - fees`.
//! Deterministic and pure: the engine loads the fills, this module counts.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use dashboard_api::serializers::{TmDayStatsDto, TmJournalNoteDto, TmJournalRowDto, TmRoundTripDto};
use dashboard_api::terminal::{JournalFn, JournalOp};
use rust_decimal::Decimal;
use shared_core::math::decimal::to_f64;
use sqlx::PgPool;

/// One fill as the journal sees it (`qty` > 0, `buy` = aggressor side of our order).
#[derive(Debug, Clone, PartialEq)]
pub struct JFill {
    pub client_id: String,
    pub symbol: String,
    pub buy: bool,
    pub price: Decimal,
    pub qty: Decimal,
    /// Fee paid (positive = cost).
    pub fee: Decimal,
    pub ts: DateTime<Utc>,
}

/// A position from flat to flat (or still open).
#[derive(Debug, Clone, PartialEq)]
pub struct RoundTrip {
    /// `<symbol>:<open ms>:<first client id>`; stable across rebuilds.
    pub id: String,
    pub symbol: String,
    pub long: bool,
    pub open_ts: DateTime<Utc>,
    /// `None` while open.
    pub close_ts: Option<DateTime<Utc>>,
    /// Largest absolute position in contracts.
    pub max_qty: Decimal,
    /// Contracts opened (entries) and closed (exits).
    pub entry_qty: Decimal,
    pub exit_qty: Decimal,
    pub entry_avg: Decimal,
    /// Zero while nothing is closed.
    pub exit_avg: Decimal,
    pub gross: Decimal,
    pub fees: Decimal,
    pub net: Decimal,
    pub fills: u32,
    /// Coins per contract (for R and MAE/MFE in quote units).
    pub contract_size: Decimal,
}

#[derive(Default)]
struct Open {
    pos: Decimal,
    avg: Decimal,
    trip: Option<RoundTrip>,
    entry_value: Decimal,
    exit_value: Decimal,
}

fn start(f: &JFill, long: bool, cs: Decimal) -> RoundTrip {
    RoundTrip {
        id: format!("{}:{}:{}", f.symbol, f.ts.timestamp_millis(), f.client_id),
        symbol: f.symbol.clone(),
        long,
        open_ts: f.ts,
        close_ts: None,
        max_qty: Decimal::ZERO,
        entry_qty: Decimal::ZERO,
        exit_qty: Decimal::ZERO,
        entry_avg: Decimal::ZERO,
        exit_avg: Decimal::ZERO,
        gross: Decimal::ZERO,
        fees: Decimal::ZERO,
        net: Decimal::ZERO,
        fills: 0,
        contract_size: cs,
    }
}

/// Builds round trips from fills sorted by time (oldest first). Closed trips in
/// close order come first, then the open ones.
#[must_use]
pub fn build(fills: &[JFill], contract_size: impl Fn(&str) -> Decimal) -> Vec<RoundTrip> {
    let mut state: HashMap<String, Open> = HashMap::new();
    let mut closed = Vec::new();
    for f in fills {
        if f.qty <= Decimal::ZERO {
            continue;
        }
        let cs = contract_size(&f.symbol);
        let o = state.entry(f.symbol.clone()).or_default();
        let signed = if f.buy { f.qty } else { -f.qty };
        let mut rest = f.qty;
        let mut fee_rest = f.fee;
        // Reduce first.
        if !o.pos.is_zero() && (o.pos > Decimal::ZERO) != f.buy {
            let close = rest.min(o.pos.abs());
            let fee = if close == rest { fee_rest } else { f.fee * close / f.qty };
            let sign = if o.pos > Decimal::ZERO { Decimal::ONE } else { -Decimal::ONE };
            if let Some(t) = o.trip.as_mut() {
                t.gross += (f.price - o.avg) * close * sign * cs;
                t.fees += fee;
                t.exit_qty += close;
                t.fills += 1;
            }
            o.exit_value += f.price * close;
            o.pos += if f.buy { close } else { -close };
            rest -= close;
            fee_rest -= fee;
            if o.pos.is_zero() {
                if let Some(mut t) = o.trip.take() {
                    t.close_ts = Some(f.ts);
                    t.exit_avg = if t.exit_qty.is_zero() { Decimal::ZERO } else { o.exit_value / t.exit_qty };
                    t.net = t.gross - t.fees;
                    closed.push(t);
                }
                o.avg = Decimal::ZERO;
                o.entry_value = Decimal::ZERO;
                o.exit_value = Decimal::ZERO;
            }
        }
        // Open or add with what is left.
        if rest > Decimal::ZERO {
            if o.pos.is_zero() {
                o.trip = Some(start(f, signed > Decimal::ZERO, cs));
            }
            let abs = o.pos.abs();
            o.avg = (o.avg * abs + f.price * rest) / (abs + rest);
            o.pos += if f.buy { rest } else { -rest };
            o.entry_value += f.price * rest;
            if let Some(t) = o.trip.as_mut() {
                t.entry_qty += rest;
                t.entry_avg = o.entry_value / t.entry_qty;
                t.fees += fee_rest;
                t.fills += 1;
            }
        }
        if let Some(t) = o.trip.as_mut() {
            t.max_qty = t.max_qty.max(o.pos.abs());
        }
    }
    let mut open: Vec<RoundTrip> = state
        .into_values()
        .filter_map(|mut o| {
            o.trip.take().map(|mut t| {
                t.exit_avg = if t.exit_qty.is_zero() { Decimal::ZERO } else { o.exit_value / t.exit_qty };
                t.net = t.gross - t.fees;
                t
            })
        })
        .collect();
    open.sort_by_key(|t| t.open_ts);
    closed.extend(open);
    closed
}

/// Closed-trip statistics for one UTC day.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DayStats {
    pub trades: u32,
    pub wins: u32,
    pub losses: u32,
    pub gross: Decimal,
    pub fees: Decimal,
    pub net: Decimal,
    /// Deepest fall of cumulative net from its running peak (starting at 0), positive.
    pub max_dd: Decimal,
    pub best: Decimal,
    pub worst: Decimal,
}

/// Stats of the trips closed on `day` (UTC), in close order.
#[must_use]
pub fn day_stats(trips: &[RoundTrip], day: NaiveDate) -> DayStats {
    let mut s = DayStats::default();
    let (mut cum, mut peak) = (Decimal::ZERO, Decimal::ZERO);
    let mut first = true;
    for t in trips.iter().filter(|t| t.close_ts.is_some_and(|c| c.date_naive() == day)) {
        s.trades += 1;
        // an exact zero net is a scratch: neither win nor loss (R-12)
        if t.net > Decimal::ZERO {
            s.wins += 1;
        } else if t.net < Decimal::ZERO {
            s.losses += 1;
        }
        s.gross += t.gross;
        s.fees += t.fees;
        s.net += t.net;
        if first || t.net > s.best {
            s.best = t.net;
        }
        if first || t.net < s.worst {
            s.worst = t.net;
        }
        first = false;
        cum += t.net;
        peak = peak.max(cum);
        s.max_dd = s.max_dd.max(peak - cum);
    }
    s
}

/// Days of fills read back to find the entries of trips closed today.
pub const LOOKBACK_DAYS: i64 = 7;

/// Most fills one read returns.
const FILL_LIMIT: i64 = 50_000;

fn jfill(f: super::store::FillRow) -> JFill {
    JFill {
        client_id: f.client_id,
        // `venue:SYMBOL:kind`, as the engine's fills list reads it
        symbol: f.instrument.split(':').nth(1).unwrap_or_default().to_string(),
        buy: f.side.eq_ignore_ascii_case("buy"),
        price: f.price,
        qty: f.qty,
        fee: f.fee,
        ts: f.ts,
    }
}

/// Fills of `account` since `from`, oldest first.
///
/// The cut is not flat in general (a position held over the window, or the
/// [`FILL_LIMIT`] newest fills only): the older fills of every instrument still
/// open at the cut are read too, so no exit fill is taken for an opening (R-05).
///
/// # Errors
/// On any SQL error.
pub async fn load_fills(pool: &PgPool, account: &str, from: DateTime<Utc>) -> Result<Vec<JFill>, sqlx::Error> {
    let rows = super::store::fills(pool, account, from, FILL_LIMIT).await?;
    // newest first: the last row is the oldest one read
    let cut = match rows.last() {
        Some(last) if rows.len() as i64 >= FILL_LIMIT => last.ts,
        _ => from,
    };
    let open = super::store::open_before(pool, account, cut).await?;
    let older = if open.is_empty() { Vec::new() } else { super::store::fills_before(pool, account, &open, cut, FILL_LIMIT).await? };
    // both lists are newest first: window, then older, reversed = oldest first
    Ok(rows.into_iter().chain(older).rev().map(jfill).collect())
}

fn start_of_day(now: DateTime<Utc>) -> DateTime<Utc> {
    now.date_naive().and_hms_opt(0, 0, 0).map_or(now, |d| d.and_utc())
}

/// Round trips over the fills of the last `days` days (contract sizes by symbol, default 1).
///
/// # Errors
/// On any SQL error.
pub async fn trips<S: std::hash::BuildHasher + Sync>(pool: &PgPool, account: &str, now: DateTime<Utc>, days: i64, cs: &HashMap<String, Decimal, S>) -> Result<Vec<RoundTrip>, String> {
    let fills = load_fills(pool, account, start_of_day(now) - chrono::Duration::days(days)).await.map_err(|e| e.to_string())?;
    Ok(build(&fills, |s| cs.get(s).copied().unwrap_or(Decimal::ONE)))
}

/// Today's closed-trip stats for the API.
///
/// # Errors
/// On any SQL error.
pub async fn day_stats_dto<S: std::hash::BuildHasher + Sync>(pool: &PgPool, account: &str, now: DateTime<Utc>, cs: &HashMap<String, Decimal, S>) -> Result<TmDayStatsDto, String> {
    let t = trips(pool, account, now, LOOKBACK_DAYS, cs).await?;
    let s = day_stats(&t, now.date_naive());
    Ok(TmDayStatsDto {
        day: now.date_naive().to_string(),
        trades: s.trades,
        wins: s.wins,
        losses: s.losses,
        win_rate: (s.trades > 0).then(|| f64::from(s.wins) / f64::from(s.trades)),
        gross: to_f64(s.gross),
        fees: to_f64(s.fees),
        net: to_f64(s.net),
        max_dd: to_f64(s.max_dd),
        best: to_f64(s.best),
        worst: to_f64(s.worst),
    })
}

/// API shape of a trip.
#[must_use]
pub fn trip_dto(t: &RoundTrip) -> TmRoundTripDto {
    TmRoundTripDto {
        id: t.id.clone(),
        symbol: t.symbol.clone(),
        long: t.long,
        open_ts: t.open_ts.timestamp_millis(),
        close_ts: t.close_ts.map(|c| c.timestamp_millis()),
        max_qty: to_f64(t.max_qty),
        entry_qty: to_f64(t.entry_qty),
        exit_qty: to_f64(t.exit_qty),
        entry_avg: to_f64(t.entry_avg),
        exit_avg: to_f64(t.exit_avg),
        gross: to_f64(t.gross),
        fees: to_f64(t.fees),
        net: to_f64(t.net),
        fills: t.fills,
        contract_size: to_f64(t.contract_size),
    }
}

/// Most trips one journal list returns (newest first).
pub const MAX_ROWS: usize = 500;

/// Recorded low / high price of each `(symbol, from, to)` (`pf_trades`), in the order asked,
/// from one query (R-07). `None` where nothing was recorded.
async fn ranges(pool: &PgPool, venue: &str, asks: &[(String, DateTime<Utc>, DateTime<Utc>)]) -> Result<Vec<Option<(f64, f64)>>, sqlx::Error> {
    if asks.is_empty() {
        return Ok(Vec::new());
    }
    let symbols: Vec<String> = asks.iter().map(|a| a.0.clone()).collect();
    let from: Vec<DateTime<Utc>> = asks.iter().map(|a| a.1).collect();
    let to: Vec<DateTime<Utc>> = asks.iter().map(|a| a.2).collect();
    // Fills carry host time, so filter on ts_local (R-06); the wider `ts`
    // bound keeps chunk pruning on the hypertable's time column.
    let rows: Vec<(i64, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT a.i, x.lo, x.hi FROM unnest($2::text[], $3::timestamptz[], $4::timestamptz[]) WITH ORDINALITY AS a(sym, f, e, i) \
         CROSS JOIN LATERAL (SELECT min(px) AS lo, max(px) AS hi FROM pf_trades WHERE venue = $1 AND symbol = a.sym \
           AND ts >= a.f - interval '1 minute' AND ts <= a.e + interval '1 minute' \
           AND ts_local >= a.f AND ts_local <= a.e) x ORDER BY a.i",
    )
    .bind(venue)
    .bind(&symbols)
    .bind(&from)
    .bind(&to)
    .fetch_all(pool)
    .await?;
    let mut out = vec![None; asks.len()];
    for (i, lo, hi) in rows {
        if let (Some(slot), Some(lo), Some(hi)) = (usize::try_from(i - 1).ok().and_then(|k| out.get_mut(k)), lo, hi) {
            *slot = Some((lo, hi));
        }
    }
    Ok(out)
}

/// Worst and best open P&L of a trip at its largest size, from the recorded price range.
#[must_use]
pub fn excursions(t: &RoundTrip, low: f64, high: f64) -> (f64, f64) {
    let size = to_f64(t.max_qty) * to_f64(t.contract_size);
    let e = to_f64(t.entry_avg);
    if t.long {
        ((low - e) * size, (high - e) * size)
    } else {
        ((e - high) * size, (e - low) * size)
    }
}

fn note_row(r: &sqlx::postgres::PgRow) -> Result<TmJournalNoteDto, sqlx::Error> {
    use sqlx::Row;
    let risk: Option<Decimal> = r.try_get("risk")?;
    let at: DateTime<Utc> = r.try_get("updated_at")?;
    Ok(TmJournalNoteDto {
        trip_id: r.try_get("trip_id")?,
        tag: r.try_get("tag")?,
        notes: r.try_get("notes")?,
        if_then: r.try_get("if_then")?,
        better: r.try_get("better")?,
        emotion: r.try_get("emotion")?,
        risk: risk.map(to_f64),
        snapshot_url: r.try_get("snapshot_url")?,
        updated_at: at.timestamp_millis(),
    })
}

/// Runs a journal operation for `account` (F2-15).
///
/// # Errors
/// On any SQL error.
pub async fn journal_op<S: std::hash::BuildHasher + Sync>(
    pool: &PgPool,
    account: &str,
    venue: &str,
    cs: &HashMap<String, Decimal, S>,
    op: JournalOp,
    now: DateTime<Utc>,
) -> Result<Vec<TmJournalRowDto>, String> {
    let e = |e: sqlx::Error| e.to_string();
    match op {
        JournalOp::Put(n) => {
            sqlx::query(
                "INSERT INTO tm_journal (account, trip_id, tag, notes, if_then, better, emotion, risk, snapshot_url, updated_at)                  VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now()) ON CONFLICT (account, trip_id) DO UPDATE SET                  tag = EXCLUDED.tag, notes = EXCLUDED.notes, if_then = EXCLUDED.if_then, better = EXCLUDED.better,                  emotion = EXCLUDED.emotion, risk = EXCLUDED.risk, snapshot_url = EXCLUDED.snapshot_url, updated_at = now()",
            )
            .bind(account)
            .bind(&n.trip_id)
            .bind(&n.tag)
            .bind(&n.notes)
            .bind(&n.if_then)
            .bind(&n.better)
            .bind(&n.emotion)
            .bind(n.risk.and_then(|r| Decimal::try_from(r).ok()))
            .bind(&n.snapshot_url)
            .execute(pool)
            .await
            .map_err(e)?;
            Ok(Vec::new())
        }
        JournalOp::List { days } => {
            let since = now - chrono::Duration::days(i64::from(days));
            let mut list: Vec<RoundTrip> = trips(pool, account, now, i64::from(days) + LOOKBACK_DAYS, cs)
                .await?
                .into_iter()
                .filter(|t| t.open_ts >= since || t.close_ts.is_none_or(|c| c >= since))
                .collect();
            list.sort_by_key(|t| std::cmp::Reverse(t.open_ts));
            list.truncate(MAX_ROWS);
            let ids: Vec<String> = list.iter().map(|t| t.id.clone()).collect();
            let notes: HashMap<String, TmJournalNoteDto> = sqlx::query(
                "SELECT trip_id, tag, notes, if_then, better, emotion, risk, snapshot_url, updated_at FROM tm_journal WHERE account = $1 AND trip_id = ANY($2)",
            )
            .bind(account)
            .bind(&ids)
            .fetch_all(pool)
            .await
            .map_err(e)?
            .iter()
            .map(note_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(e)?
            .into_iter()
            .map(|n| (n.trip_id.clone(), n))
            .collect();
            let asks: Vec<(String, DateTime<Utc>, DateTime<Utc>)> = list.iter().map(|t| (t.symbol.clone(), t.open_ts, t.close_ts.unwrap_or(now))).collect();
            let spans = ranges(pool, venue, &asks).await.map_err(e)?;
            let mut rows = Vec::with_capacity(list.len());
            for (t, span) in list.iter().zip(spans) {
                let ex = span.map(|(lo, hi)| excursions(t, lo, hi));
                let note = notes.get(&t.id).cloned();
                let r = note.as_ref().and_then(|n| n.risk).filter(|r| *r > 0.0).map(|risk| to_f64(t.net) / risk);
                rows.push(TmJournalRowDto { trip: trip_dto(t), mae: ex.map(|x| x.0), mfe: ex.map(|x| x.1), r, note });
            }
            Ok(rows)
        }
    }
}

/// The API's journal function over `pool` for `account`.
#[must_use]
pub fn journal_handler<S: std::hash::BuildHasher + Send + Sync + 'static>(pool: PgPool, account: String, venue: String, cs: HashMap<String, Decimal, S>) -> JournalFn {
    let cs = std::sync::Arc::new(cs);
    std::sync::Arc::new(move |op| {
        let (pool, account, venue, cs) = (pool.clone(), account.clone(), venue.clone(), std::sync::Arc::clone(&cs));
        Box::pin(async move { journal_op(&pool, &account, &venue, &cs, op, Utc::now()).await })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    fn f(id: &str, sym: &str, buy: bool, price: Decimal, qty: Decimal, fee: Decimal, sec: i64) -> JFill {
        JFill { client_id: id.into(), symbol: sym.into(), buy, price, qty, fee, ts: Utc.timestamp_opt(1_800_000_000 + sec, 0).unwrap() }
    }

    #[test]
    fn partial_exits_close_one_trip_with_averaged_prices() {
        // buy 1 @100, buy 1 @110 (avg 105), sell 0.5 @120, sell 1.5 @100
        let fills = [
            f("a", "X", true, dec!(100), dec!(1), dec!(0.1), 0),
            f("b", "X", true, dec!(110), dec!(1), dec!(0.1), 1),
            f("c", "X", false, dec!(120), dec!(0.5), dec!(0.05), 2),
            f("d", "X", false, dec!(100), dec!(1.5), dec!(0.15), 3),
        ];
        let t = build(&fills, |_| Decimal::ONE);
        assert_eq!(t.len(), 1);
        let r = &t[0];
        assert!(r.long);
        assert_eq!(r.entry_avg, dec!(105));
        // exits: 0.5 x 120 + 1.5 x 100 = 210 over 2 -> 105
        assert_eq!(r.exit_avg, dec!(105));
        // 0.5 x 15 + 1.5 x (-5) = 0
        assert_eq!(r.gross, dec!(0));
        assert_eq!(r.fees, dec!(0.40));
        assert_eq!(r.net, dec!(-0.40));
        assert_eq!(r.max_qty, dec!(2));
        assert_eq!(r.fills, 4);
        assert!(r.close_ts.is_some());
        assert_eq!(r.id, format!("X:{}:a", fills[0].ts.timestamp_millis()));
    }

    #[test]
    fn flip_splits_the_fill_and_its_fee() {
        // short 1 @50 (fee 1), buy 3 @40 (fee 3): closes +10, opens long 2 @40 with fee 2
        let fills = [f("s", "Y", false, dec!(50), dec!(1), dec!(1), 0), f("b", "Y", true, dec!(40), dec!(3), dec!(3), 5)];
        let t = build(&fills, |_| dec!(10));
        assert_eq!(t.len(), 2);
        assert!(!t[0].long);
        assert_eq!(t[0].gross, dec!(100)); // (40 - 50) x 1 x -1 x 10
        assert_eq!(t[0].fees, dec!(2)); // 1 + 3 x 1/3
        assert_eq!(t[0].net, dec!(98));
        assert!(t[1].long);
        assert!(t[1].close_ts.is_none());
        assert_eq!(t[1].entry_qty, dec!(2));
        assert_eq!(t[1].entry_avg, dec!(40));
        assert_eq!(t[1].fees, dec!(2));
    }

    #[test]
    fn excursions_follow_the_side() {
        let fills = [f("a", "X", true, dec!(100), dec!(2), dec!(0), 0)];
        let long = &build(&fills, |_| dec!(10))[0];
        assert_eq!(excursions(long, 95.0, 103.0), (-100.0, 60.0)); // (95-100) x 2 x 10, (103-100) x 2 x 10
        let fills = [f("b", "X", false, dec!(100), dec!(1), dec!(0), 0)];
        let short = &build(&fills, |_| Decimal::ONE)[0];
        assert_eq!(excursions(short, 95.0, 103.0), (-3.0, 5.0));
    }

    #[test]
    fn symbols_do_not_mix_and_day_stats_track_drawdown() {
        let fills = [
            f("1", "A", true, dec!(10), dec!(1), dec!(0), 0),
            f("2", "B", false, dec!(20), dec!(1), dec!(0), 1),
            f("3", "A", false, dec!(13), dec!(1), dec!(0), 2), // +3
            f("4", "B", true, dec!(25), dec!(1), dec!(0), 3),  // -5
            f("5", "A", true, dec!(10), dec!(1), dec!(0), 4),
            f("6", "A", false, dec!(11), dec!(1), dec!(0), 5), // +1
        ];
        let t = build(&fills, |_| Decimal::ONE);
        assert_eq!(t.iter().map(|r| r.net).collect::<Vec<_>>(), vec![dec!(3), dec!(-5), dec!(1)]);
        let s = day_stats(&t, fills[0].ts.date_naive());
        assert_eq!((s.trades, s.wins, s.losses), (3, 2, 1));
        assert_eq!(s.net, dec!(-1));
        assert_eq!(s.max_dd, dec!(5)); // peak 3 -> -2
        assert_eq!((s.best, s.worst), (dec!(3), dec!(-5)));
        assert_eq!(day_stats(&t, NaiveDate::from_ymd_opt(2001, 1, 1).unwrap()), DayStats::default());
    }

    async fn scratch() -> PgPool {
        let url = std::env::var("TM_TEST_DATABASE_URL").expect("TM_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        super::super::store::ensure_schema(&pool).await.unwrap();
        pool
    }

    async fn put_fill(pool: &PgPool, acct: &str, id: &str, buy: bool, price: Decimal, qty: Decimal, ts: DateTime<Utc>) {
        sqlx::query("INSERT INTO tm_fills (account, client_id, instrument, side, price, qty, role, fee, ts) VALUES ($1, $2, 'binance_usdm:XUSDT:perp', $3, $4, $5, 'taker', 0, $6)")
            .bind(acct)
            .bind(id)
            .bind(if buy { "BUY" } else { "SELL" })
            .bind(price)
            .bind(qty)
            .bind(ts)
            .execute(pool)
            .await
            .unwrap();
    }

    /// R-05: a position opened before the window must not turn its exit fill into a phantom opposite trip.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn a_position_held_over_the_window_closes_its_own_trip() {
        let pool = scratch().await;
        let acct = format!("test-{}", uuid::Uuid::new_v4());
        let now = Utc::now();
        put_fill(&pool, &acct, "open", true, dec!(100), dec!(1), now - chrono::Duration::days(10)).await;
        put_fill(&pool, &acct, "exit", false, dec!(110), dec!(1), now - chrono::Duration::hours(1)).await;
        let t = trips(&pool, &acct, now, LOOKBACK_DAYS, &HashMap::new()).await.unwrap();
        assert_eq!(t.len(), 1, "one trip, not a phantom short: {t:?}");
        assert!(t[0].long);
        assert!(t[0].close_ts.is_some());
        assert_eq!(t[0].net, dec!(10));
        sqlx::query("DELETE FROM tm_fills WHERE account = $1").bind(&acct).execute(&pool).await.unwrap();
    }

    /// R-07: the price ranges of all trips come from one query, in the order asked, `None` where nothing was recorded.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (TM_TEST_DATABASE_URL)"]
    async fn ranges_of_many_trips_come_from_one_query() {
        let pool = scratch().await;
        sqlx::query("CREATE TABLE IF NOT EXISTS pf_trades (ts TIMESTAMPTZ NOT NULL, ts_local TIMESTAMPTZ NOT NULL, venue TEXT NOT NULL, symbol TEXT NOT NULL, px DOUBLE PRECISION NOT NULL, qty DOUBLE PRECISION NOT NULL, side TEXT NOT NULL, trade_id TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        let venue = format!("v-{}", uuid::Uuid::new_v4());
        let t0 = Utc.timestamp_opt(1_800_000_000, 0).unwrap();
        for (sec, px) in [(1, 10.0), (2, 14.0), (3, 12.0), (100, 50.0)] {
            let ts = t0 + chrono::Duration::seconds(sec);
            sqlx::query("INSERT INTO pf_trades VALUES ($1, $1, $2, 'AAA', $3, 1, 'buy', 'x')").bind(ts).bind(&venue).bind(px).execute(&pool).await.unwrap();
        }
        let s = chrono::Duration::seconds;
        let asks = [("AAA".to_string(), t0, t0 + s(5)), ("BBB".to_string(), t0, t0 + s(5)), ("AAA".to_string(), t0 + s(90), t0 + s(110))];
        let r = ranges(&pool, &venue, &asks).await.unwrap();
        assert_eq!(r, vec![Some((10.0, 14.0)), None, Some((50.0, 50.0))]);
        assert!(ranges(&pool, &venue, &[]).await.unwrap().is_empty());
    }
}
