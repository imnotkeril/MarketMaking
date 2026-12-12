//! Fee and size scenarios over one recorded window (docs/plan.md BIG-02).
//!
//! Every cell is one [`HistoryHost`] run of the same instance with another
//! deposit and fee tier; limits and money parameters scale with the deposit and
//! all cells are fed the same rows. Tiers and what they ask for come from
//! `config/fees/scenarios/<venue>.yaml`, rates from `config/fees/<venue>.yaml`.
//! A tier the run's own volume on that venue would not earn is reported "not
//! reachable". The strategy is whatever the instance names, on one venue or
//! several, so `mm` / `mm_pro` plug in as they are (different tiers per venue
//! need a paper engine that has them: F3-08).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, ensure, Context};
use chrono::Duration;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shared_core::fees::{FeeSchedule, DEFAULT_GROUP, RETAIL};
use shared_core::market::{Instrument, InstrumentId, MdPayload, VenueId};
use sqlx::PgConnection;

use super::runtime::replay::{HistoryHost, Summary, Window};
use super::runtime::source_pf::Timed;
use super::runtime::InstanceCfg;
use super::strategies::registry;

/// Deposits of the BIG-02 table, quote units.
pub const DEPOSITS: [u32; 3] = [10_000, 100_000, 1_000_000];

/// Columns of the tier axis, in report order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    Retail,
    Vip,
    Mm,
}

impl Slot {
    pub const ALL: [Self; 3] = [Self::Retail, Self::Vip, Self::Mm];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Retail => "retail",
            Self::Vip => "vip",
            Self::Mm => "mm",
        }
    }
}

/// One tier of a venue and what it takes to be on it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TierRule {
    /// Tier id of the fee schedule.
    pub tier: Option<String>,
    /// Why there is no tier to run (rates not published / not read).
    pub unavailable: Option<String>,
    /// Trading volume needed within `volume_days`, quote units.
    pub volume_usd: Option<Decimal>,
    /// Days the volume is counted over; 30 when not given.
    pub volume_days: Option<u32>,
    /// Assets on the venue that qualify instead of the volume.
    pub assets_usd: Option<Decimal>,
    /// Maker share of the venue's volume needed, percent.
    pub maker_share_pct: Option<Decimal>,
    /// A condition a replay cannot check (token holdings and the like).
    pub also: Option<String>,
}

/// `config/fees/scenarios/<venue>.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueScenarios {
    pub venue: VenueId,
    /// Weight of a symbol group in the venue's maker share; 1 when not listed.
    #[serde(default)]
    pub share_weight: BTreeMap<String, Decimal>,
    pub retail: TierRule,
    pub vip: TierRule,
    pub mm: TierRule,
}

impl VenueScenarios {
    #[must_use]
    pub const fn rule(&self, slot: Slot) -> &TierRule {
        match slot {
            Slot::Retail => &self.retail,
            Slot::Vip => &self.vip,
            Slot::Mm => &self.mm,
        }
    }

    /// Weight of `symbol` in the venue's maker share.
    fn weight(&self, schedule: &FeeSchedule, symbol: &str) -> Decimal {
        let w = &self.share_weight;
        w.get(schedule.group_of(symbol)).or_else(|| w.get(DEFAULT_GROUP)).copied().unwrap_or(Decimal::ONE)
    }

    /// Checks the file against the venue's fee schedule.
    ///
    /// # Errors
    /// A slot with neither or both of `tier` / `unavailable`, or an unknown tier.
    pub fn validate(&self, schedule: &FeeSchedule) -> anyhow::Result<()> {
        ensure!(schedule.venue == self.venue, "scenarios of {} against fees of {}", self.venue, schedule.venue);
        for slot in Slot::ALL {
            let rule = self.rule(slot);
            let name = slot.name();
            ensure!(rule.tier.is_some() != rule.unavailable.is_some(), "{} {name}: give `tier` or `unavailable`", self.venue);
            if let Some(tier) = &rule.tier {
                ensure!(schedule.tier(tier).is_some(), "{} {name}: no tier {tier:?} in the fee schedule", self.venue);
            }
        }
        Ok(())
    }

    /// Reads `<dir>/<venue>.yaml`.
    ///
    /// # Errors
    /// A missing or damaged file.
    pub fn load(dir: &Path, venue: &VenueId) -> anyhow::Result<Self> {
        let path = dir.join(format!("{venue}.yaml"));
        let file: Self = config::Config::builder()
            .add_source(config::File::from(path.as_path()).format(config::FileFormat::Yaml))
            .build()
            .and_then(config::Config::try_deserialize)
            .with_context(|| format!("scenarios {}", path.display()))?;
        ensure!(file.venue == *venue, "{} describes {}", path.display(), file.venue);
        Ok(file)
    }
}

/// The instance at another deposit and tier per venue. Money limits and the parameters
/// named in `money_params` grow in proportion to the deposit.
///
/// # Errors
/// A money parameter the strategy does not have or that is not a number.
pub fn scaled(base: &InstanceCfg, deposit: Decimal, tiers: BTreeMap<VenueId, String>, money_params: &[String]) -> anyhow::Result<InstanceCfg> {
    ensure!(base.deposit > Decimal::ZERO && deposit > Decimal::ZERO, "deposits must be positive");
    let scale = |v: Decimal| (v * deposit / base.deposit).normalize();
    let mut cfg = base.clone();
    cfg.deposit = deposit;
    cfg.fee_tier = tiers;
    cfg.limits.max_position_usd = scale(base.limits.max_position_usd);
    cfg.limits.max_order_usd = scale(base.limits.max_order_usd);
    if money_params.is_empty() {
        return Ok(cfg);
    }
    let entry = registry::find(&base.strategy).ok_or_else(|| anyhow!("unknown strategy {:?}", base.strategy))?;
    let specs = (entry.meta)().params;
    for name in money_params {
        let spec = specs.iter().find(|s| s.name == name).ok_or_else(|| anyhow!("{} has no parameter {name:?}", base.strategy))?;
        let value = base.params.get(name).or(spec.default.as_ref()).ok_or_else(|| anyhow!("{name} has no value"))?;
        let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
        let number: Decimal = text.parse().with_context(|| format!("{name}: {text:?} is not a number"))?;
        cfg.params.insert(name.clone(), Value::String(scale(number).to_string()));
    }
    Ok(cfg)
}

/// Whether the account would really be on the tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", content = "why", rename_all = "snake_case")]
pub enum Reach {
    Reachable(String),
    NotReachable(String),
    /// Depends on something a replay cannot see.
    Unchecked(String),
    /// The venue has no rates for the slot; the run paid retail there.
    NoRates(String),
}

impl Reach {
    fn text(&self) -> String {
        match self {
            Self::Reachable(why) => format!("reachable: {why}"),
            Self::NotReachable(why) => format!("**not reachable**: {why}"),
            Self::Unchecked(why) => format!("not fully checked: {why}"),
            Self::NoRates(why) => format!("no rates, run at retail: {why}"),
        }
    }
}

/// What a run traded on one venue, for the requirement check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Traded {
    pub window: Duration,
    pub notional: Decimal,
    pub maker: Decimal,
    /// Maker notional times the venue's share weights.
    pub weighted_maker: Decimal,
    /// Recorded public volume of the traded instruments in the window.
    pub market: Decimal,
    /// Volume of the whole venue in the window, weighted the same way.
    pub venue_market: Option<Decimal>,
}

impl Traded {
    /// Volume of `days`, if the window's pace holds.
    #[must_use]
    pub fn projected(&self, days: u32) -> Decimal {
        let ms = Decimal::from(self.window.num_milliseconds().max(1));
        self.notional * Decimal::from(days) * Decimal::from(86_400_000) / ms
    }
}

fn money(v: Decimal) -> String {
    let m = Decimal::from(1_000_000);
    let k = Decimal::from(1_000);
    let (value, unit) = if v.abs() >= m * k {
        (v / m / k, "B")
    } else if v.abs() >= m {
        (v / m, "M")
    } else if v.abs() >= k {
        (v / k, "k")
    } else {
        (v, "")
    };
    format!("${}{unit}", round(value, 2))
}

fn round(v: Decimal, places: u32) -> Decimal {
    v.round_dp_with_strategy(places, RoundingStrategy::MidpointAwayFromZero).normalize()
}

/// Requirement of `rule` against what the run traded.
#[must_use]
pub fn reach(rule: &TierRule, deposit: Decimal, traded: &Traded) -> Reach {
    let mut met = Vec::new();
    let mut open = Vec::new();
    if let Some(need) = rule.volume_usd {
        let days = rule.volume_days.unwrap_or(30);
        let made = traded.projected(days);
        if made >= need {
            met.push(format!("{days}d volume {} >= {}", money(made), money(need)));
        } else if let Some(assets) = rule.assets_usd.filter(|a| deposit >= *a) {
            met.push(format!("deposit >= {}", money(assets)));
        } else {
            let short = if made > Decimal::ZERO { format!(", {}x short", round(need / made, 0)) } else { String::new() };
            return Reach::NotReachable(format!("needs {} in {days}d, run pace {}{short}", money(need), money(made)));
        }
    }
    if let Some(need) = rule.maker_share_pct {
        let share = |total: Decimal| traded.weighted_maker * Decimal::ONE_HUNDRED / total;
        if let Some(total) = traded.venue_market.map(|v| v.max(traded.market)).filter(|v| *v > Decimal::ZERO) {
            let made = share(total);
            let shown = format!("maker share about {} % of the venue", round(made, 4));
            if made < need {
                return Reach::NotReachable(format!("needs maker share {need} %, {shown}"));
            }
            met.push(format!("{shown} >= {need} %"));
        } else if traded.market > Decimal::ZERO && share(traded.market) < need {
            // The venue trades at least the recorded instruments.
            return Reach::NotReachable(format!("needs maker share {need} %, run has at most {} %", round(share(traded.market), 4)));
        } else {
            open.push(format!("maker share >= {need} %: venue volume unknown"));
        }
    }
    if let Some(also) = &rule.also {
        open.push(format!("needs {also}"));
    }
    if !open.is_empty() {
        met.extend(open);
        return Reach::Unchecked(met.join("; "));
    }
    Reach::Reachable(if met.is_empty() { "no requirement".into() } else { met.join("; ") })
}

/// One venue of a row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VenueResult {
    pub venue: VenueId,
    /// Tier the run paid.
    pub tier: String,
    /// Rates of the venue's first instrument.
    pub maker_bps: Decimal,
    pub taker_bps: Decimal,
    pub notional: Decimal,
    pub maker_notional: Decimal,
    /// Volume of 30 days if the window's pace holds.
    pub projected_30d: Decimal,
    pub reach: Reach,
}

/// One row of the table.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CellResult {
    pub deposit: Decimal,
    pub slot: Slot,
    pub venues: Vec<VenueResult>,
    /// `None`: no venue has rates for this slot, nothing was run.
    pub summary: Option<Summary>,
    pub not_run: Option<String>,
}

/// A traded instrument and its weight in the venue's maker share.
struct Contract {
    meta: Instrument,
    weight: Decimal,
}

struct Cell {
    deposit: Decimal,
    slot: Slot,
    tiers: BTreeMap<VenueId, String>,
    out: PathBuf,
    host: Option<HistoryHost>,
}

/// Tier per venue in `slot`. A venue without rates for the slot stays on
/// retail; empty when no venue has any.
fn tiers_of(scenarios: &BTreeMap<VenueId, VenueScenarios>, slot: Slot) -> BTreeMap<VenueId, String> {
    if scenarios.values().all(|s| s.rule(slot).tier.is_none()) {
        return BTreeMap::new();
    }
    let tier = |s: &VenueScenarios| s.rule(slot).tier.clone().unwrap_or_else(|| RETAIL.to_owned());
    scenarios.iter().map(|(venue, s)| (venue.clone(), tier(s))).collect()
}

/// What to run.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Scenario files, one per venue of the instance.
    pub dir: PathBuf,
    pub deposits: Vec<Decimal>,
    /// Strategy parameters in quote units: they scale with the deposit.
    pub money_params: Vec<String>,
    /// 24 h volume of every symbol of the venues, see [`load_day_volumes`].
    /// Without it a maker share can only be refused, not confirmed.
    pub day_volumes: BTreeMap<InstrumentId, Decimal>,
}

/// 24 h quote volume per instrument of `venues`, from the catalog: today's
/// numbers, not those of the replayed window.
///
/// # Errors
/// A database error.
pub async fn load_day_volumes(conn: &mut PgConnection, venues: &BTreeSet<VenueId>) -> anyhow::Result<BTreeMap<InstrumentId, Decimal>> {
    let names: Vec<String> = venues.iter().map(ToString::to_string).collect();
    let rows: Vec<(String, f64)> = sqlx::query_as(
        "SELECT venue || ':' || symbol || ':' || kind, vol_24h_usd FROM platform_instruments
         WHERE venue = ANY($1) AND vol_24h_usd > 0",
    )
    .bind(names)
    .fetch_all(conn)
    .await
    .context("24 h volumes")?;
    let parse = |(id, v): (String, f64)| Some((id.parse().ok()?, Decimal::from_f64_retain(v)?.round_dp(2)));
    Ok(rows.into_iter().filter_map(parse).collect())
}

/// All cells of one instance over one window.
pub struct Runner {
    scenarios: BTreeMap<VenueId, VenueScenarios>,
    schedules: BTreeMap<String, FeeSchedule>,
    window: Window,
    instruments: BTreeMap<InstrumentId, Contract>,
    cells: Vec<Cell>,
    /// Recorded public volume per venue.
    market: BTreeMap<VenueId, Decimal>,
    /// Weighted volume per whole venue in the window.
    venue_market: BTreeMap<VenueId, Decimal>,
}

impl Runner {
    /// Builds one replay per deposit and slot under `out`.
    ///
    /// # Errors
    /// A missing or bad scenario file, or an invalid scaled config.
    pub fn new(
        base: &InstanceCfg,
        catalog: &[Instrument],
        schedules: BTreeMap<String, FeeSchedule>,
        plan: &Plan,
        window: &Window,
        out: &Path,
    ) -> anyhow::Result<Self> {
        let mut scenarios = BTreeMap::new();
        for venue in base.instruments.iter().map(|i| &i.venue).collect::<BTreeSet<_>>() {
            let schedule = schedules.get(venue.as_str()).ok_or_else(|| anyhow!("no fee schedule for {venue}"))?;
            let s = VenueScenarios::load(&plan.dir, venue)?;
            s.validate(schedule)?;
            scenarios.insert(venue.clone(), s);
        }
        let mut instruments = BTreeMap::new();
        for id in &base.instruments {
            let meta = catalog.iter().find(|i| i.id == *id).ok_or_else(|| anyhow!("{id} is not in the catalog"))?.clone();
            let weight = scenarios[&id.venue].weight(&schedules[id.venue.as_str()], &id.symbol);
            instruments.insert(id.clone(), Contract { meta, weight });
        }
        let part_of_day = Decimal::from((window.to - window.from).num_milliseconds()) / Decimal::from(86_400_000);
        let mut venue_market: BTreeMap<VenueId, Decimal> = BTreeMap::new();
        for (id, volume) in &plan.day_volumes {
            if let Some(s) = scenarios.get(&id.venue) {
                let weight = s.weight(&schedules[id.venue.as_str()], &id.symbol);
                *venue_market.entry(id.venue.clone()).or_default() += volume * weight * part_of_day;
            }
        }
        let mut cells = Vec::new();
        for &deposit in &plan.deposits {
            for slot in Slot::ALL {
                let out = out.join(format!("{}-{}", deposit.normalize(), slot.name()));
                let mut cell = Cell { deposit, slot, tiers: tiers_of(&scenarios, slot), out, host: None };
                if !cell.tiers.is_empty() {
                    let cfg = scaled(base, deposit, cell.tiers.clone(), &plan.money_params)?;
                    let host = HistoryHost::new(&cfg, catalog, schedules.clone(), window, &cell.out);
                    cell.host = Some(host.with_context(|| format!("deposit {deposit}, {}", slot.name()))?);
                }
                cells.push(cell);
            }
        }
        Ok(Self { scenarios, schedules, window: *window, instruments, cells, market: BTreeMap::new(), venue_market })
    }

    /// Feeds every cell the same rows.
    ///
    /// # Errors
    /// A file error.
    pub fn feed(&mut self, rows: &[Timed]) -> anyhow::Result<()> {
        for row in rows.iter().filter(|r| r.at >= self.window.from && r.at < self.window.to) {
            if let MdPayload::Trade(t) = &row.event.payload {
                if let Some(c) = self.instruments.get(&row.event.instrument) {
                    *self.market.entry(row.event.instrument.venue.clone()).or_default() += c.meta.notional(t.qty, t.price);
                }
            }
        }
        for host in self.cells.iter_mut().filter_map(|c| c.host.as_mut()) {
            host.feed(rows.to_vec())?;
        }
        Ok(())
    }

    /// Ends every run and checks its tiers.
    ///
    /// # Errors
    /// A file error.
    pub fn finish(mut self) -> anyhow::Result<Vec<CellResult>> {
        let mut results = Vec::with_capacity(self.cells.len());
        for cell in std::mem::take(&mut self.cells) {
            let mut result = CellResult { deposit: cell.deposit, slot: cell.slot, venues: Vec::new(), summary: None, not_run: None };
            if let Some(host) = cell.host {
                result.summary = Some(host.finish()?);
                let traded = self.traded(&cell.out.join("fills.csv"))?;
                for (venue, tier) in cell.tiers {
                    let t = traded.get(&venue).copied().unwrap_or_default();
                    result.venues.push(self.venue(venue, tier, cell.slot, cell.deposit, &t)?);
                }
            } else {
                let why = |s: &VenueScenarios| s.rule(cell.slot).unavailable.clone();
                result.not_run = Some(self.scenarios.values().filter_map(why).collect::<Vec<_>>().join("; "));
            }
            results.push(result);
        }
        Ok(results)
    }

    fn venue(&self, venue: VenueId, tier: String, slot: Slot, deposit: Decimal, traded: &Traded) -> anyhow::Result<VenueResult> {
        let symbol = self.instruments.keys().find(|i| i.venue == venue).map_or("", |i| i.symbol.as_str());
        let rates = self.schedules[venue.as_str()].rates(symbol, &tier)?;
        let rule = self.scenarios[&venue].rule(slot);
        let reach = rule.unavailable.as_ref().map_or_else(|| reach(rule, deposit, traded), |why| Reach::NoRates(why.clone()));
        Ok(VenueResult {
            tier,
            maker_bps: rates.maker_bps,
            taker_bps: rates.taker_bps,
            notional: traded.notional,
            maker_notional: traded.maker,
            projected_30d: traded.projected(30),
            reach,
            venue,
        })
    }

    /// Volumes per venue of a run, from its `fills.csv`.
    fn traded(&self, path: &Path) -> anyhow::Result<BTreeMap<VenueId, Traded>> {
        let window = self.window.to - self.window.from;
        let empty = |v: &VenueId| Traded {
            window,
            market: self.market.get(v).copied().unwrap_or_default(),
            venue_market: self.venue_market.get(v).copied(),
            ..Traded::default()
        };
        let mut out: BTreeMap<VenueId, Traded> = self.scenarios.keys().map(|v| (v.clone(), empty(v))).collect();
        let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split(',').collect();
            let [_, _, id, _, price, qty, role, ..] = cols.as_slice() else { bail!("short fill row {line:?}") };
            let id: InstrumentId = id.parse().map_err(|_| anyhow!("bad instrument in {line:?}"))?;
            let contract = self.instruments.get(&id).ok_or_else(|| anyhow!("unknown instrument in {line:?}"))?;
            let notional = contract.meta.notional(qty.parse()?, price.parse()?);
            let t = out.entry(id.venue).or_default();
            t.notional += notional;
            if *role == "maker" {
                t.maker += notional;
                t.weighted_maker += notional * contract.weight;
            }
        }
        Ok(out)
    }
}

/// Text per venue, with the venue's name when there are several.
fn per_venue(venues: &[VenueResult], text: impl Fn(&VenueResult) -> String) -> String {
    if let [one] = venues {
        return text(one);
    }
    venues.iter().map(|v| format!("{}: {}", v.venue, text(v))).collect::<Vec<_>>().join("<br>")
}

/// The table as markdown.
#[must_use]
pub fn report(base: &InstanceCfg, window: &Window, results: &[CellResult]) -> String {
    let mut s = String::new();
    let instruments = base.instruments.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
    let hours = round(Decimal::from((window.to - window.from).num_seconds()) / Decimal::from(3_600), 2);
    // Writing to a String cannot fail.
    let _ = writeln!(s, "## `{}` on {instruments}", base.strategy);
    let _ = writeln!(s, "\n{} to {} ({hours} h). Paper replay.\n", window.from.to_rfc3339(), window.to.to_rfc3339());
    let _ = writeln!(s, "| deposit | tier | maker / taker bps | fills (maker) | volume | 30d pace | fees | net PnL | net bps | refused | reachability |");
    let _ = writeln!(s, "|---|---|---|---|---|---|---|---|---|---|---|");
    for r in results {
        let (deposit, slot) = (money(r.deposit), r.slot.name());
        let Some(x) = &r.summary else {
            let why = r.not_run.as_deref().unwrap_or_default();
            let _ = writeln!(s, "| {deposit} | {slot} | - | - | - | - | - | - | - | - | not run: {why} |");
            continue;
        };
        let net = x.equity - x.deposit;
        let bps = if x.notional.is_zero() { "-".into() } else { round(net * Decimal::from(10_000) / x.notional, 2).to_string() };
        let _ = writeln!(
            s,
            "| {deposit} | {slot} {} | {} | {} ({}) | {} | {} | {} | {} | {bps} | {} | {} |",
            per_venue(&r.venues, |v| format!("`{}`", v.tier)),
            per_venue(&r.venues, |v| format!("{} / {}", v.maker_bps, v.taker_bps)),
            x.fills,
            x.maker_fills,
            money(x.notional),
            per_venue(&r.venues, |v| money(v.projected_30d)),
            round(x.fees, 2),
            round(net, 2),
            x.refused.values().sum::<u64>(),
            per_venue(&r.venues, |v| v.reach.text()),
        );
    }
    s.push_str(
        "\nLimits and order size scale with the deposit. 30d pace = window volume extrapolated, not measured; \
         maker share = against today's 24 h catalog volume of the venue. \
         Fees are what the run paid at that tier, reachable or not. The fill model has no own market impact \
         (BIG-03), so a large order fills like a small one wherever prints are big enough.\n",
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::testkit::{btc, cfg, instrument, schedules, t};
    use rust_decimal_macros::dec;
    use shared_core::fees::Role;
    use shared_core::market::{BookSnapshot, MdEvent, TradePrint};
    use shared_core::types::{Level, Side};

    fn dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees/scenarios")
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("fee-scenarios-{name}-{}", std::process::id()))
    }

    /// Hand-computed: on a $10,000 fill the fee in dollars equals the rate in bps.
    #[test]
    fn should_charge_the_hand_computed_fee_and_rebate_of_every_tier() {
        let want = [
            ("binance_usdm", [Some((dec!(2), dec!(5))), Some((dec!(1.2), dec!(3.2))), None]),
            ("bybit_linear", [Some((dec!(2), dec!(5.5))), Some((dec!(0), dec!(2.5))), Some((dec!(-0.2), dec!(2.5)))]),
            ("okx_swap", [Some((dec!(2), dec!(5))), Some((dec!(-1), dec!(2.5))), None]),
            ("binance_spot", [Some((dec!(10), dec!(10))), Some((dec!(1.1), dec!(2.3))), None]),
            ("mexc_spot", [Some((dec!(0), dec!(5))), Some((dec!(0), dec!(4))), None]),
            ("gate_spot", [Some((dec!(10), dec!(10))), Some((dec!(9), dec!(9))), None]),
            ("hyperliquid", [Some((dec!(1.5), dec!(4.5))), Some((dec!(0), dec!(2.4))), None]),
        ];
        let all = schedules();
        for (venue, fees) in want {
            let s = VenueScenarios::load(&dir(), &VenueId::new(venue).unwrap()).unwrap();
            s.validate(&all[venue]).unwrap();
            for (slot, want) in Slot::ALL.into_iter().zip(fees) {
                let got = s.rule(slot).tier.as_ref().map(|tier| {
                    let rates = all[venue].rates("BTCUSDT", tier).unwrap();
                    (rates.fee(Role::Maker, dec!(10000)), rates.fee(Role::Taker, dec!(10000)))
                });
                assert_eq!(got, want, "{venue} {}", slot.name());
            }
        }
    }

    fn rows(id: &InstrumentId) -> Vec<Timed> {
        let side = |p| vec![Level::new(p, dec!(100000))];
        let timed = |ms: i64, payload| {
            let event = MdEvent { instrument: id.clone(), ts_exchange: t(ms), ts_local: t(ms), payload };
            Timed { at: t(ms), event }
        };
        let mut out = Vec::new();
        for s in 1..60 {
            let book = BookSnapshot { bids: side(dec!(100)), asks: side(dec!(100.1)), sequence: None };
            out.push(timed(s * 1_000, MdPayload::Book(book)));
            if s == 35 {
                let print = TradePrint { price: dec!(99.9), qty: dec!(1000000), aggressor: Side::Sell, trade_id: "1".into() };
                out.push(timed(s * 1_000 + 1, MdPayload::Trade(print)));
            }
        }
        out
    }

    /// The probe rests 200 USD (2 @ 100), one print fills it as maker, the
    /// market exit at 100 pays taker.
    #[test]
    fn should_run_every_cell_with_scaled_size_and_hand_computed_fees() {
        for (venue, symbol, want) in [
            // fees of the round trip at $10k: retail, vip, mm
            ("binance_usdm", "BTCUSDT", [Some(dec!(0.14)), Some(dec!(0.088)), None]),
            ("bybit_linear", "BTCUSDT", [Some(dec!(0.15)), Some(dec!(0.05)), Some(dec!(0.046))]),
        ] {
            let mut base = cfg(0);
            let id: InstrumentId = format!("{venue}:{symbol}:perp").parse().unwrap();
            base.instruments = vec![id.clone()];
            let tier = base.fee_tier.remove(&btc().venue).unwrap();
            let latency = base.latency.remove(&btc().venue).unwrap();
            base.fee_tier.insert(id.venue.clone(), tier);
            base.latency.insert(id.venue.clone(), latency);
            let catalog = [Instrument { id: id.clone(), ..instrument() }];
            let window = Window { from: t(0), to: t(60_000), warmup: Duration::zero() };
            let out = tmp(venue);
            let deposits = DEPOSITS.map(Decimal::from).to_vec();
            let plan = Plan { dir: dir(), deposits, money_params: vec!["order_usd".into()], day_volumes: BTreeMap::new() };
            let mut runner = Runner::new(&base, &catalog, schedules(), &plan, &window, &out).unwrap();
            runner.feed(&rows(&id)).unwrap();
            let results = runner.finish().unwrap();
            assert_eq!(results.len(), 9);
            for (i, r) in results.iter().enumerate() {
                let times = [dec!(1), dec!(10), dec!(100)][i / 3];
                let fees = r.summary.as_ref().map(|s| s.fees);
                assert_eq!(fees, want[i % 3].map(|f| f * times), "{venue} row {i}");
                if let Some(s) = &r.summary {
                    assert_eq!((s.fills, s.maker_fills, s.notional), (2, 1, dec!(400) * times), "{venue} row {i}");
                    let [v] = r.venues.as_slice() else { panic!("one venue: {r:?}") };
                    assert_eq!((v.notional, v.maker_notional), (dec!(400) * times, dec!(200) * times));
                    // One minute is 1 / 43,200 of 30 days.
                    assert_eq!(v.projected_30d, dec!(17280000) * times);
                }
            }
            let text = report(&base, &window, &results);
            assert!(text.contains("not reachable"), "{text}");
            std::fs::remove_dir_all(out).unwrap();
        }
    }

    #[test]
    fn should_mark_a_tier_the_volume_does_not_earn() {
        let traded = |notional: Decimal, market: Decimal| Traded {
            window: Duration::days(1),
            notional,
            maker: notional,
            weighted_maker: notional,
            market,
            venue_market: None,
        };
        let vip = TierRule { volume_usd: Some(dec!(3000)), ..TierRule::default() };
        assert!(matches!(reach(&vip, dec!(1), &traded(dec!(100), dec!(0))), Reach::Reachable(_)));
        assert!(matches!(reach(&vip, dec!(1), &traded(dec!(99), dec!(0))), Reach::NotReachable(_)));
        let by_assets = TierRule { assets_usd: Some(dec!(500)), ..vip };
        assert!(matches!(reach(&by_assets, dec!(500), &traded(dec!(99), dec!(0))), Reach::Reachable(_)));
        let share = TierRule { maker_share_pct: Some(dec!(1)), ..TierRule::default() };
        assert!(matches!(reach(&share, dec!(1), &traded(dec!(9), dec!(1000))), Reach::NotReachable(_)));
        assert!(matches!(reach(&share, dec!(1), &traded(dec!(10), dec!(1000))), Reach::Unchecked(_)));
        let whole = |venue| Traded { venue_market: Some(venue), ..traded(dec!(10), dec!(500)) };
        assert!(matches!(reach(&share, dec!(1), &whole(dec!(1000))), Reach::Reachable(_)));
        assert!(matches!(reach(&share, dec!(1), &whole(dec!(1001))), Reach::NotReachable(_)));
        let token = TierRule { also: Some("100 BNB held".into()), ..TierRule::default() };
        let token = TierRule { volume_usd: Some(dec!(30)), ..token };
        let want = Reach::Unchecked("30d volume $30 >= $30; needs 100 BNB held".into());
        assert_eq!(reach(&token, dec!(1), &traded(dec!(1), dec!(1))), want);
    }

    #[test]
    fn should_scale_limits_and_money_params_with_the_deposit() {
        let base = cfg(0);
        let tiers = |t: &str| BTreeMap::from([(btc().venue, t.to_owned())]);
        let c = scaled(&base, dec!(1000000), tiers("vip3"), &["order_usd".into()]).unwrap();
        assert_eq!((c.deposit, c.limits.max_position_usd, c.limits.max_order_usd), (dec!(1000000), dec!(500000), dec!(100000)));
        assert_eq!(c.params["order_usd"], "20000");
        assert_eq!(c.fee_tier.values().next().unwrap(), "vip3");
        assert!(scaled(&base, dec!(10), tiers("retail"), &["nope".into()]).is_err());
    }

    #[test]
    fn should_give_each_venue_its_own_tier_and_keep_retail_where_a_slot_has_no_rates() {
        let venues: Vec<VenueId> = ["binance_usdm", "bybit_linear"].map(|v| VenueId::new(v).unwrap()).to_vec();
        let all: BTreeMap<VenueId, VenueScenarios> = venues.iter().map(|v| (v.clone(), VenueScenarios::load(&dir(), v).unwrap())).collect();
        let tiers = |slot| tiers_of(&all, slot).into_values().collect::<Vec<_>>();
        assert_eq!(tiers(Slot::Vip), ["vip3", "pro1"]);
        assert_eq!(tiers(Slot::Mm), ["retail", "mm1"]);
        let binance = BTreeMap::from([(venues[0].clone(), all[&venues[0]].clone())]);
        assert!(tiers_of(&binance, Slot::Mm).is_empty(), "nothing to run");
    }

    #[test]
    fn should_weight_the_whole_venue_like_the_own_fills() {
        let id = |s: &str| format!("bybit_linear:{s}:perp").parse::<InstrumentId>().unwrap();
        let mut base = cfg(0);
        base.instruments = vec![id("BTCUSDT")];
        let venue = VenueId::new("bybit_linear").unwrap();
        base.latency = base.latency.into_values().map(|l| (venue.clone(), l)).collect();
        let catalog = [Instrument { id: id("BTCUSDT"), ..instrument() }];
        let day_volumes = [(id("BTCUSDT"), dec!(1000)), (id("PEPEUSDT"), dec!(100)), (btc(), dec!(7))].into();
        let plan = Plan { dir: dir(), day_volumes, ..Plan::default() };
        let window = Window { from: t(0), to: t(6 * 3_600_000), warmup: Duration::zero() };
        let runner = Runner::new(&base, &catalog, schedules(), &plan, &window, &tmp("weight")).unwrap();
        // A quarter of a day of 1,000 x 1 + 100 x 8; another venue does not count.
        assert_eq!(runner.venue_market, BTreeMap::from([(venue, dec!(450))]));
    }
}
