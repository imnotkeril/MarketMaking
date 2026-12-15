//! Data-quality gate and health of the venues while the host runs (F3-10).
//!
//! [`Health`] answers two questions about an instrument: can the clock offset
//! of its venue be trusted, and does it trade at all. At the start a "no"
//! keeps the instance out ([`Health::refusal`]); while it runs, its orders may
//! then only reduce ([`Health::screen`]), cancels always pass. [`run_health`]
//! reads the venue catalogs again and again, the connectors measure their
//! clocks themselves.
//!
//! The other faults live elsewhere: silent quotes in `replay::StaleWatch`,
//! gaps, panics and event loops in `core`, a dead database in `host`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use shared_core::market::{
    Execution, Instrument, InstrumentId, InstrumentStatus, MarketData, MdEvent, MdPayload, OrderRequest, Stream, VenueId,
};
use sqlx::PgPool;
use tokio::time::MissedTickBehavior;
use tracing::warn;

use super::config::InstanceCfg;
use super::host::Wants;
use crate::platform::account::Account;

const CATALOG_EVERY: std::time::Duration = std::time::Duration::from_mins(1);
const CATALOG_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// Venues report the settlement time to the millisecond, not always the same one.
const FUNDING_SLACK_SECS: i64 = 60;

/// `health` of `config/strategies.yaml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealthSection {
    /// Largest trusted difference between a venue's clock and ours. Event
    /// times are corrected by the offset, so this only has to catch nonsense;
    /// the Docker VM was seen 9 s behind (same limit as `MM_MAX_CLOCK_DRIFT_MS`).
    pub max_clock_offset_ms: u32,
}

impl Default for HealthSection {
    fn default() -> Self {
        Self { max_clock_offset_ms: 30_000 }
    }
}

/// Why nothing may be opened on an instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    ClockUnknown,
    /// Milliseconds.
    ClockOffset(i64),
    NotTrading(InstrumentStatus),
}

impl Trouble {
    /// Same problem, whatever the measured value.
    #[must_use]
    pub fn same_kind(self, other: Self) -> bool {
        self == other || matches!((self, other), (Self::ClockOffset(_), Self::ClockOffset(_)))
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClockUnknown => f.write_str("clock offset of the venue is unknown"),
            Self::ClockOffset(ms) => write!(f, "clock offset of the venue is {ms} ms, above the limit"),
            Self::NotTrading(status) => write!(f, "not trading: {}", status_text(*status)),
        }
    }
}

const fn status_text(status: InstrumentStatus) -> &'static str {
    match status {
        InstrumentStatus::Trading => "trading",
        InstrumentStatus::Halted => "halted",
        InstrumentStatus::PreLaunch => "prelaunch",
        InstrumentStatus::Delisted => "delisted",
    }
}

/// `None` = the instrument trades.
#[must_use]
pub fn not_trading(status: InstrumentStatus) -> Option<Trouble> {
    (status != InstrumentStatus::Trading).then_some(Trouble::NotTrading(status))
}

struct Venue {
    source: Arc<dyn MarketData>,
    seen: Mutex<Seen>,
}

/// What is known from the last good answers.
#[derive(Default)]
struct Seen {
    status: BTreeMap<InstrumentId, InstrumentStatus>,
    /// Last clock offset within the limit.
    offset_ms: i64,
    /// The last catalog request failed; told once.
    failing: bool,
}

impl Venue {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Health of all venues, shared by the feed and every instance. Cheap to clone.
#[derive(Clone)]
pub struct Health {
    venues: Arc<BTreeMap<VenueId, Venue>>,
    max_offset_ms: u64,
}

impl Health {
    /// `catalog` is what the venues listed at the start.
    #[must_use]
    pub fn new(sources: BTreeMap<VenueId, Arc<dyn MarketData>>, catalog: &[Instrument], max_offset_ms: u32) -> Self {
        let venue = |(id, source): (VenueId, _)| {
            let status = catalog.iter().filter(|i| i.id.venue == id).map(|i| (i.id.clone(), i.status)).collect();
            (id, Venue { source, seen: Mutex::new(Seen { status, ..Seen::default() }) })
        };
        Self { venues: Arc::new(sources.into_iter().map(venue).collect()), max_offset_ms: max_offset_ms.into() }
    }

    fn clock_trouble(&self, venue: &Venue) -> Option<Trouble> {
        match venue.source.clock_offset_ms() {
            None => Some(Trouble::ClockUnknown),
            Some(ms) => (ms.unsigned_abs() > self.max_offset_ms).then_some(Trouble::ClockOffset(ms)),
        }
    }

    /// Why nothing may be opened on `id` right now, if so. An instrument or a
    /// venue nobody knows is refused as well.
    #[must_use]
    pub fn trouble(&self, id: &InstrumentId) -> Option<Trouble> {
        let Some(venue) = self.venues.get(&id.venue) else { return Some(Trouble::ClockUnknown) };
        let status = venue.seen().status.get(id).copied().unwrap_or(InstrumentStatus::Delisted);
        not_trading(status).or_else(|| self.clock_trouble(venue))
    }

    /// Why this instance must not start now, if so. The clocks are measured
    /// when the market data is subscribed, so ask after that.
    #[must_use]
    pub fn refusal(&self, cfg: &InstanceCfg) -> Option<String> {
        cfg.instruments.iter().find_map(|id| self.trouble(id).map(|t| format!("{id}: {t}")))
    }

    /// Like [`Self::refusal`] for a start that only closes: what does not trade
    /// is no reason to leave the position to itself, a wrong clock is.
    #[must_use]
    pub fn clock_refusal<'a>(&self, ids: impl IntoIterator<Item = &'a InstrumentId>) -> Option<String> {
        let trouble = |venue| self.venues.get(venue).map_or(Some(Trouble::ClockUnknown), |v| self.clock_trouble(v));
        ids.into_iter().find_map(|id| trouble(&id.venue).map(|t| format!("{id}: {t}")))
    }

    /// Turns down orders that could open something on an instrument in trouble.
    ///
    /// # Errors
    /// The instrument and what is wrong with it.
    pub fn screen(&self, orders: &[OrderRequest], account: &Account) -> Result<(), String> {
        let bad = |o: &OrderRequest| self.trouble(&o.instrument).map(|t| format!("{}: {t}", o.instrument));
        orders.iter().filter(|o| !account.reduces(o)).find_map(bad).map_or(Ok(()), Err)
    }

    /// Clock offset to stamp events with: the last one that can be trusted. A
    /// wrong value would move the clock of the instances, and since that never
    /// goes back, freeze it later on: no order and no cancel would arrive.
    #[must_use]
    pub fn offset(&self, venue: &VenueId) -> Duration {
        let Some(venue) = self.venues.get(venue) else { return Duration::zero() };
        let mut seen = venue.seen();
        if let (Some(ms), None) = (venue.source.clock_offset_ms(), self.clock_trouble(venue)) {
            seen.offset_ms = ms;
        }
        Duration::milliseconds(seen.offset_ms)
    }

    /// Reads the catalogs once. A venue that does not answer keeps its last
    /// known state: its silence is what the stale-quotes watchdog is for.
    pub async fn refresh(&self) {
        for (id, venue) in self.venues.iter() {
            let list = match tokio::time::timeout(CATALOG_TIMEOUT, venue.source.instruments()).await {
                Ok(Ok(list)) if list.is_empty() => Err("empty catalog".to_owned()),
                Ok(Ok(list)) => Ok(list),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("timeout".to_owned()),
            };
            let mut seen = venue.seen();
            match list {
                Ok(list) => {
                    seen.failing = false;
                    for status in seen.status.values_mut() {
                        *status = InstrumentStatus::Delisted;
                    }
                    seen.status.extend(list.into_iter().map(|i| (i.id, i.status)));
                }
                Err(error) => {
                    if !std::mem::replace(&mut seen.failing, true) {
                        warn!(venue = %id, error, "catalog not refreshed; halts of this venue are not seen until it is");
                    }
                }
            }
        }
    }
}

/// Refreshes the catalogs every minute; never returns.
pub async fn run_health(health: Health) {
    let mut tick = tokio::time::interval(CATALOG_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The first one is due at once, and the catalogs were just loaded.
    tick.tick().await;
    loop {
        tick.tick().await;
        health.refresh().await;
    }
}

// ---------------------------------------------------------------- warmup

/// Streams that are never silent for a whole warmup window, with their table.
const HISTORY: [(Stream, &str); 3] = [(Stream::Book, "pf_book"), (Stream::Bbo, "pf_bbo"), (Stream::Trades, "pf_trades")];

/// What of `wants` has recorded rows in `[from, to)`.
///
/// # Errors
/// On any database error.
pub async fn recorded(
    pool: &PgPool,
    wants: &Wants,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<BTreeSet<(InstrumentId, Stream)>, sqlx::Error> {
    let mut found = BTreeSet::new();
    for (id, streams) in wants {
        for (stream, table) in HISTORY.iter().filter(|(s, _)| streams.contains(s)) {
            let sql = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4)");
            let any: bool =
                sqlx::query_scalar(&sql).bind(id.venue.as_str()).bind(&id.symbol).bind(from).bind(to).fetch_one(pool).await?;
            if any {
                found.insert((id.clone(), *stream));
            }
        }
    }
    Ok(found)
}

/// Why a warmup cannot work, if so: a strategy that asks for quotes or trades
/// would start cold without anybody noticing.
#[must_use]
pub fn missing_history(wants: &Wants, recorded: &BTreeSet<(InstrumentId, Stream)>) -> Option<String> {
    wants.iter().find_map(|(id, streams)| {
        let missing = HISTORY.iter().find(|(s, _)| streams.contains(s) && !recorded.contains(&(id.clone(), *s)));
        missing.map(|(s, _)| format!("no recorded {s} of {id} in the warmup window"))
    })
}

// ---------------------------------------------------------------- funding

/// A settlement went by with a position and without a known rate.
#[derive(Debug, Clone, PartialEq)]
pub struct MissedFunding {
    pub instrument: InstrumentId,
    pub at: DateTime<Utc>,
    pub qty: rust_decimal::Decimal,
}

/// Finds funding the account could not book. The account settles at the last
/// predicted rate; where none was seen it books nothing, and that must show.
#[derive(Debug, Default)]
pub struct FundingWatch {
    checked: Option<DateTime<Utc>>,
    /// Settlement time of the last predicted rate.
    known: BTreeMap<InstrumentId, DateTime<Utc>>,
}

impl FundingWatch {
    pub fn observe(&mut self, event: &MdEvent) {
        if let MdPayload::Funding(f) = &event.payload {
            if let (true, Some(at)) = (f.predicted, f.funding_time) {
                self.known.insert(event.instrument.clone(), at);
            }
        }
    }

    /// Settlements since the last call that nobody can book, each once.
    pub fn check(&mut self, account: &Account, now: DateTime<Utc>) -> Vec<MissedFunding> {
        let Some(before) = self.checked.replace(now) else { return Vec::new() };
        let exec = account.exec();
        let missed = |p: shared_core::market::Position| {
            let every = i64::from(exec.instrument(&p.instrument)?.funding_interval_h.filter(|h| *h > 0)?) * 3_600;
            // Intervals are counted from midnight UTC everywhere.
            let at = DateTime::from_timestamp(now.timestamp().div_euclid(every) * every, 0)?;
            let told = self.known.get(&p.instrument).is_some_and(|t| *t + Duration::seconds(FUNDING_SLACK_SECS) >= at);
            (at > before && !told).then_some(MissedFunding { instrument: p.instrument, at, qty: p.qty })
        };
        exec.positions().into_iter().filter(|p| !p.qty.is_zero()).filter_map(missed).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::btc;
    use super::*;

    #[test]
    fn episodes_are_told_by_kind_not_by_value() {
        let halted = Trouble::NotTrading(InstrumentStatus::Halted);
        assert!(Trouble::ClockOffset(31_000).same_kind(Trouble::ClockOffset(32_000)));
        assert!(halted.same_kind(halted));
        assert!(!Trouble::ClockOffset(31_000).same_kind(Trouble::ClockUnknown));
        assert!(!halted.same_kind(Trouble::NotTrading(InstrumentStatus::Delisted)));
    }

    #[test]
    fn what_nobody_knows_is_not_traded() {
        let health = Health::new(BTreeMap::new(), &[], 1);
        assert_eq!(health.trouble(&btc()), Some(Trouble::ClockUnknown));
        assert_eq!(health.offset(&btc().venue), Duration::zero());
    }

    /// Scratch database only, with the platform's migrations.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn postgres_history_is_found_inside_the_window_only() {
        let pool = PgPool::connect(&std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL")).await.unwrap();
        let mut id = btc();
        id.symbol = format!("T{}", Utc::now().timestamp_micros());
        let at = Utc::now();
        sqlx::query(
            "INSERT INTO pf_trades (ts, ts_local, venue, symbol, px, qty, side, trade_id) VALUES ($1, $1, $2, $3, 1, 1, 'BUY', '1')",
        )
        .bind(at)
        .bind(id.venue.as_str())
        .bind(&id.symbol)
        .execute(&pool)
        .await
        .unwrap();
        let wants = Wants::from([(id.clone(), [Stream::Book, Stream::Trades, Stream::Funding].into())]);
        let s = Duration::seconds(1);
        let found = recorded(&pool, &wants, at - s, at + s).await.unwrap();
        assert_eq!(found, BTreeSet::from([(id.clone(), Stream::Trades)]));
        assert!(missing_history(&wants, &found).unwrap().contains("book"));
        assert!(recorded(&pool, &wants, at + s, at + s * 2).await.unwrap().is_empty());
    }
}
