//! Contract between the dashboard DTOs and the hand-written TypeScript types (M6-4).
//!
//! One sample of every DTO is rendered into `dashboard/types/contract.fixture.ts`, typed with the
//! interfaces of `dashboard/types`. This test fails when that file is stale; `npx tsc --noEmit`
//! fails when a field is renamed, missing or extra on either side.
//!
//! Each DTO is rendered twice: `_full` (every `Option` is `Some`, every list has one element, and
//! TypeScript must have every field) and `_sparse` (`None` and empty lists).
//!
//! Not covered: bodies built with `json!`, and the inside of `serde_json::Value` fields.

use std::fmt::Write as _;

use dashboard_api::history::{AlertRow, FillRow, SignalRow};
use dashboard_api::lab::*;
use dashboard_api::rest_handlers::{ControlResponse, LoginResponse};
use dashboard_api::serializers::*;
use serde::de::{DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, Visitor};
use serde::{forward_to_deserialize_any, Deserialize, Deserializer, Serialize};
use serde_json::{json, Error};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../dashboard/types/contract.fixture.ts"
);
const REGENERATE: &str = "UPDATE_CONTRACT=1 cargo test -p dashboard_api --test contract";
const TIME: &str = "2026-01-02T03:04:05Z";

/// A value for a `String` field. Fields that TypeScript narrows to a literal union need a member of
/// that union; `tsc` names every one that is missing here.
fn text(owner: &str, field: &str) -> &'static str {
    match (owner, field) {
        (
            "TradeDto" | "FillDto" | "QuoteDto" | "AlertDto" | "MarkoutPointDto" | "VenueHealthDto"
            | "PerExchangeStatDto",
            "venue",
        ) => "Binance",
        ("ScrRowDto" | "ScrCoinDto" | "ScrListingDto" | "ScrVenueStatusDto", "venue") => "gate",
        ("ScrRankingDto", "window") => "1h",
        ("TradeDto" | "FillDto" | "MarkoutPointDto", "side") => "Buy",
        ("PositionDto", "side") => "FLAT",
        ("PmFillDto", "side") => "bid",
        ("PfLiquidationDto", "side") => "buy",
        (
            "TmTradeDto" | "TmOrderDto" | "TmExecDto" | "TmFillDto" | "StFillDto" | "StOrderDto",
            "side",
        ) => "BUY",
        ("QuoteDto", "bid_status" | "ask_status") => "ACK",
        ("RegimeDto" | "PhaseSpacePointDto", "regime") => "Ranging",
        ("AlertDto", "severity") => "INFO",
        ("AlertDto", "kind") => "System",
        ("ComponentHealthDto" | "VenueHealthDto" | "PerExchangeStatDto", "status") => "OK",
        ("PmMarketDto", "state") => "quoting",
        ("ArbRouteDto" | "ArbOppDto" | "ArbTradeDto", "kind") => "cross",
        ("ArbOppDto" | "ArbTradeDto", "fee_case") => "retail",
        ("PfInstrumentDto", "class") => "T1",
        ("PfInstrumentDto", "record_mode") => "full",
        ("TmOrderDto" | "StOrderDto", "kind") => "limit",
        ("TmOrderDto", "tif") => "gtc",
        ("TmOrderDto" | "StOrderDto", "status") => "open",
        ("TmExecDto", "kind") => "ack",
        ("TmAlertDto", "kind") => "price",
        ("TmScanRowDto", "state") => "stands",
        ("TmAlertDto", "mode") => "median",
        ("TmExecDto" | "TmFillDto" | "StFillDto", "role") => "maker",
        ("StInstanceDto", "capture") => "off",
        ("StInstanceDto", "lifecycle") => "paper",
        ("StInstanceDto", "desired_state") => "running",
        ("StCommandDto", "action") => "start",
        ("StCommandDto", "effect") => "now",
        ("StErrorDto", "error") => "internal",
        ("LabErrorDto", "error") => "database",
        ("LabRunDto" | "LabScanRowDto", "status") => "ok",
        ("TmJournalNoteDto", "tag") => "breakout",
        _ => "s",
    }
}

/// A value for a `serde_json::Value` field. Rust does not know its shape, so it is the smallest one
/// TypeScript accepts.
fn opaque(owner: &str, field: &str) -> serde_json::Value {
    match (owner, field) {
        ("StInstanceDetailDto", "config") => json!({ "params": {}, "limits": {} }),
        ("StInstanceDetailDto", "report")
        | ("LabHypothesisDetailDto", "oos_equity" | "sample_trades") => json!(null),
        _ => json!({}),
    }
}

/// A deserializer that invents a value for any type, so no sample is written by hand and a new field
/// reaches the fixture by itself.
#[derive(Clone, Copy)]
struct Filler {
    full: bool,
    owner: &'static str,
    field: &'static str,
}

macro_rules! scalars {
    ($($method:ident => $visit:ident($value:expr),)*) => {$(
        fn $method<V: Visitor<'static>>(self, visitor: V) -> Result<V::Value, Error> {
            visitor.$visit($value)
        }
    )*};
}

impl Deserializer<'static> for Filler {
    type Error = Error;

    scalars! {
        deserialize_bool => visit_bool(true),
        deserialize_i8 => visit_i8(1),
        deserialize_i16 => visit_i16(1),
        deserialize_i32 => visit_i32(1),
        deserialize_i64 => visit_i64(1),
        deserialize_u8 => visit_u8(1),
        deserialize_u16 => visit_u16(1),
        deserialize_u32 => visit_u32(1),
        deserialize_u64 => visit_u64(1),
        deserialize_f32 => visit_f32(1.5),
        deserialize_f64 => visit_f64(1.5),
        // `chrono` reads its timestamps through `str`, `String` fields through `string`.
        deserialize_str => visit_borrowed_str(TIME),
    }

    fn deserialize_string<V: Visitor<'static>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_borrowed_str(text(self.owner, self.field))
    }

    fn deserialize_option<V: Visitor<'static>>(self, visitor: V) -> Result<V::Value, Error> {
        if self.full {
            visitor.visit_some(self)
        } else {
            visitor.visit_none()
        }
    }

    fn deserialize_seq<V: Visitor<'static>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(Elements {
            of: self,
            left: usize::from(self.full),
        })
    }

    fn deserialize_tuple<V: Visitor<'static>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_seq(Elements {
            of: self,
            left: len,
        })
    }

    fn deserialize_struct<V: Visitor<'static>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let at = Filler {
            owner: name,
            ..self
        };
        visitor.visit_map(Fields {
            at,
            left: fields.iter(),
        })
    }

    fn deserialize_identifier<V: Visitor<'static>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_borrowed_str(self.field)
    }

    fn deserialize_any<V: Visitor<'static>>(self, visitor: V) -> Result<V::Value, Error> {
        opaque(self.owner, self.field)
            .into_deserializer()
            .deserialize_any(visitor)
    }

    forward_to_deserialize_any! {
        <V: Visitor<'static>>
        i128 u128 char bytes byte_buf unit unit_struct newtype_struct tuple_struct map enum ignored_any
    }
}

struct Elements {
    of: Filler,
    left: usize,
}

impl SeqAccess<'static> for Elements {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'static>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(self.of).map(Some)
    }
}

struct Fields {
    at: Filler,
    left: std::slice::Iter<'static, &'static str>,
}

impl MapAccess<'static> for Fields {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'static>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        let Some(field) = self.left.next() else {
            return Ok(None);
        };
        self.at.field = field;
        seed.deserialize(self.at).map(Some)
    }

    fn next_value_seed<T: DeserializeSeed<'static>>(&mut self, seed: T) -> Result<T::Value, Error> {
        seed.deserialize(self.at)
    }
}

fn sample<T: Deserialize<'static>>(full: bool) -> T {
    T::deserialize(Filler {
        full,
        owner: "",
        field: "",
    })
    .unwrap_or_else(|e| panic!("no sample of {}: {e}", std::any::type_name::<T>()))
}

/// `dashboard_api::serializers::StPageDto<dashboard_api::serializers::StFillDto>` -> `StPageDto`.
fn short_name<T>() -> &'static str {
    let name = std::any::type_name::<T>();
    let name = name.split('<').next().unwrap_or(name);
    name.rsplit("::").next().unwrap_or(name)
}

#[derive(Default)]
struct Fixture {
    body: String,
    rendered: Vec<&'static str>,
}

impl Fixture {
    fn constant<T: Serialize>(&mut self, name: &str, ts: &str, value: &T) {
        let json = serde_json::to_string_pretty(value).expect("serialize");
        write!(self.body, "\nexport const {name}: {ts} = {json};\n").expect("write to string");
        self.rendered.push(short_name::<T>());
    }

    /// Both samples of a DTO; `full` is the type of the `_full` one.
    fn pair<T: Serialize>(&mut self, name: &str, ts: &str, full: &str, some: &T, none: &T) {
        self.constant(&format!("{name}_full"), full, some);
        self.constant(&format!("{name}_sparse"), ts, none);
    }

    fn dto<T: Serialize + Deserialize<'static>>(&mut self, name: &str, ts: &str) {
        self.pair(
            name,
            ts,
            &format!("Required<{ts}>"),
            &sample::<T>(true),
            &sample::<T>(false),
        );
    }
}

/// `x::<XDto>("Ts")` for a list of DTOs, named after the Rust type.
macro_rules! dtos {
    ($fixture:ident, $($dto:ty => $ts:literal,)*) => {$(
        $fixture.dto::<$dto>(&stringify!($dto).replace([' ', '<', '>', ':'], ""), $ts);
    )*};
}

fn rest_and_state(f: &mut Fixture) {
    dtos! { f,
        TradeDto => "Trade",
        SeriesPointDto => "EquityPoint",
        TickDto => "TickData",
        FillDto => "Fill",
        MarkoutPointDto => "MarkoutPoint",
        MarkoutCurveDto => "MarkoutCurve",
        ResearchResultDto => "ResearchResult",
        AttributionDto => "Attribution",
        QuoteDto => "Quote",
        RegimeDto => "RegimeState",
        PositionDto => "PositionState",
        PnlDto => "PnLState",
        AlertDto => "AlertData",
        AggregatedLevelDto => "AggregatedLevel",
        AggregatedOrderbookDto => "AggregatedOrderbook",
        ComponentHealthDto => "ComponentHealth",
        VenueHealthDto => "VenueHealth",
        ResourceUsageDto => "ResourceUsage",
        LatencyPointDto => "HealthData[\"latency_history\"][number]",
        ResourceHistoryPointDto => "HealthData[\"resource_history\"][number]",
        ErrorRateBucketDto => "ErrorRateBucket",
        HealthDto => "HealthData",
        PerExchangeStatDto => "PerExchangeStat",
        PhaseSpacePointDto => "PhaseSpacePoint",
        PmLevelDto => "PmLevel",
        PmQuoteDto => "PmQuote",
        PmMarketDto => "PmMarket",
        PmCandidateDto => "PmCandidate",
        PmTotalsDto => "PmTotals",
        PmStateDto => "PmState",
        PmFillDto => "PmFill",
        PmEventDto => "PmEvent",
        PmPnlPointDto => "PmPnlPoint",
        ArbFeeDto => "ArbFee",
        ArbConfigDto => "ArbConfig",
        ArbBookDto => "ArbBook",
        ArbRouteDto => "ArbRoute",
        ArbFundingDto => "ArbFunding",
        ArbOppDto => "ArbOpp",
        ArbTradeDto => "ArbTrade",
        ArbTotalsDto => "ArbTotals",
        ArbStateDto => "ArbState",
        ArbFundingPrintDto => "ArbFundingPrint",
        ArbBasisPointDto => "ArbBasisPoint",
        ScrRowDto => "ScrRow",
        ScrRankingDto => "ScrRanking",
        ScrPointDto => "ScrPoint",
        ScrCoinDto => "ScrCoin",
        ScrListingDto => "ScrListing",
        ScrSlotDto => "ScrSlot",
        ScrVenueStatusDto => "ScrVenueStatus",
        ScrStatusDto => "ScrStatus",
        PfInstrumentDto => "PfInstrument",
        PfVenueCountDto => "PfVenueCount",
        PfCatalogDto => "PfCatalog",
        PfStreamDto => "PfStream",
        PfFundingDto => "PfFunding",
        PfLiquidationDto => "PfLiquidation",
        PfLiqTotalDto => "PfLiqTotal",
        PfRecorderDto => "PfRecorder",
        PfStateDto => "PfState",
        PfFeeDto => "PfFee",
    }
    // The live `signal` message has no `regime`; the history row below has it, so the field is
    // optional in TypeScript by design.
    f.pair(
        "SignalDto",
        "SignalState",
        "Required<Omit<SignalState, \"regime\">>",
        &sample::<SignalDto>(true),
        &sample::<SignalDto>(false),
    );
}

fn terminal_strategies_lab(f: &mut Fixture) {
    dtos! { f,
        TmInstrumentDto => "TmInstrument",
        TmBookDto => "TmBook",
        TmDepthDto => "TmDepth",
        TmClusterDto => "TmCluster",
        TmClustersDto => "TmClusters",
        TmDensLvlDto => "TmDensLvl",
        TmDensityDto => "TmDensity",
        TmIcebergDto => "TmIceberg",
        TmKlineDto => "TmKline",
        TmFpCellDto => "TmFpCell",
        TmFpBarDto => "TmFpBar",
        TmFootprintDto => "TmFootprint",
        TmProfileDto => "TmProfile",
        TmTradeDto => "TmTrade",
        TmTradesDto => "TmTrades",
        TmMarketDto => "TmMarket",
        TmOrderDto => "TmOrder",
        TmPositionDto => "TmPosition",
        TmLockDto => "TmLock",
        TmAccountDto => "TmAccount",
        TmExecDto => "TmExec",
        TmFillDto => "TmFill",
        TmOrderResultDto => "TmOrderResult",
        TmRoundTripDto => "TmRoundTrip",
        TmJournalNoteDto => "TmJournalNote",
        TmJournalRowDto => "TmJournalRow",
        TmDayStatsDto => "TmDayStats",
        TmAlertDto => "TmAlert",
        TmAlertResultDto => "TmAlertResult",
        TmScanRowDto => "TmScanRow",
        TmScanDto => "TmScan",
        TmUnlockDto => "TmUnlock",
        TmSettingDto => "TmSetting",
        StPositionDto => "StPosition",
        StInstanceDto => "StInstance",
        StHostDto => "StHost",
        StStateDto => "StState",
        StStrategyDto => "StStrategy",
        StInstanceDetailDto => "StInstanceDetail",
        StPageDto<StFillDto> => "StPage<StFill>",
        StEquityDto => "StEquityPoint",
        StFillDto => "StFill",
        StOrderDto => "StOrder",
        StEventDto => "StEvent",
        StCommandDto => "StCommandResult",
        StErrorDto => "StError",
        LabPageDto<LabRunDto> => "LabPage<LabRun>",
        LabTrialsDto => "LabTrials",
        LabHypothesisDto => "LabHypothesis",
        LabBoardRowDto => "LabBoardRow",
        LabResultDto => "LabResult",
        LabFoldDto => "LabFold",
        LabRunDto => "LabRun",
        LabHypothesisDetailDto => "LabHypothesisDetail",
        LabPageDto<LabScanRowDto> => "LabPage<LabScanRow>",
        LabScanRowDto => "LabScanRow",
        LabScanDto => "LabScan",
        LabErrorDto => "LabError",
    }
}

/// History rows and login/control answers: DTOs outside `serializers.rs` and `lab.rs`.
fn hand_built(f: &mut Fixture) {
    let signal = |regime: Option<&str>| SignalRow {
        cum_delta: 1.5,
        ofi: 1.5,
        momentum: 1.5,
        vol_accel: 1.5,
        spread_bps: 1.5,
        regime_confidence: 1.5,
        regime: regime.map(Into::into),
        timestamp: TIME.into(),
    };
    f.pair(
        "SignalRow",
        "SignalState",
        "Required<SignalState>",
        &signal(Some("Ranging")),
        &signal(None),
    );

    let fill = |value: Option<f64>| FillRow {
        fill_id: "s".into(),
        venue: "Binance".into(),
        side: "Buy".into(),
        size: 1.5,
        price: 1.5,
        fee: 1.5,
        pnl: value,
        order_id: "s".into(),
        timestamp: TIME.into(),
        mid_at_quote: value,
        mid_at_fill: value,
    };
    f.pair(
        "FillRow",
        "Fill",
        "Required<Fill>",
        &fill(Some(1.5)),
        &fill(None),
    );

    let alert = |venue: Option<&str>| AlertRow {
        id: "s".into(),
        severity: "INFO".into(),
        kind: "System".into(),
        venue: venue.map(Into::into),
        message: "s".into(),
        timestamp: TIME.into(),
    };
    f.pair(
        "AlertRow",
        "AlertData",
        "Required<AlertData>",
        &alert(Some("Binance")),
        &alert(None),
    );

    let login = LoginResponse {
        token: "s".into(),
        expires_at: TIME.into(),
    };
    f.constant("LoginResponse_full", "Required<LoginResponse>", &login);

    let control = |message: Option<&str>| ControlResponse {
        ok: true,
        mode: "Running".into(),
        message: message.map(Into::into),
    };
    f.pair(
        "ControlResponse",
        "ControlResponse",
        "Required<ControlResponse>",
        &control(Some("s")),
        &control(None),
    );
}

/// Every WebSocket message. The `match` in each block stops compiling when a variant is added.
fn messages(f: &mut Fixture) {
    macro_rules! ws {
        ($message:ident, $ts:literal, $($variant:ident($payload:expr),)*) => {{
            let all = [$($message::$variant($payload),)*];
            for message in &all {
                match message { $($message::$variant(_))|* => {} }
            }
            $(f.constant(
                concat!(stringify!($message), "_", stringify!($variant)),
                $ts,
                &$message::$variant($payload),
            );)*
        }};
    }
    ws!(
        WsOut,
        "WsMessage",
        Tick(sample(true)),
        Fill(sample(true)),
        Quote(sample(true)),
        Regime(sample(true)),
        Alert(sample(true)),
        Signal(sample(true)),
        Orderbook(sample(true)),
        Pnl(sample(true)),
        Position(sample(true)),
        Health(sample(true)),
        PhaseSpace(sample(true)),
        PerExchange(vec![sample(true)]),
    );
    ws!(
        PmWsOut,
        "PmWsMessage",
        PmState(sample(true)),
        PmFill(sample(true)),
        PmEvent(sample(true)),
    );
    ws!(
        ArbWsOut,
        "ArbWsMessage",
        ArbState(sample(true)),
        ArbTrade(sample(true)),
    );
    ws!(PfWsOut, "PfWsMessage", PfState(sample(true)),);
    ws!(
        TmWsOut,
        "TmWsMessage",
        TmBook(sample(true)),
        TmDepth(sample(true)),
        TmDensity(sample(true)),
        TmIceberg(sample(true)),
        TmTrades(sample(true)),
        TmMarket(sample(true)),
        TmAccount(sample(true)),
        TmExec(sample(true)),
        TmAlerts(sample(true)),
    );
    ws!(StWsOut, "StWsMessage", StState(sample(true)),);
}

/// The type names used in `body` that `module` exports, as one import line.
fn import(module: &str, source: &str, body: &str) -> String {
    let used: std::collections::BTreeSet<&str> = body
        .split("export const ")
        .filter_map(|c| c.split_once(": ")?.1.split_once(" = "))
        .flat_map(|(ts, _)| ts.split(|c: char| !c.is_ascii_alphanumeric()))
        .collect();
    let names: Vec<&str> = used
        .into_iter()
        .filter(|name| {
            source.lines().any(|line| {
                line.strip_prefix("export interface ")
                    .or_else(|| line.strip_prefix("export type "))
                    .is_some_and(|rest| {
                        rest.split(|c: char| !c.is_ascii_alphanumeric()).next() == Some(name)
                    })
            })
        })
        .collect();
    format!(
        "import type {{\n  {},\n}} from \"{module}\";\n",
        names.join(",\n  ")
    )
}

fn render() -> Fixture {
    let mut f = Fixture::default();
    rest_and_state(&mut f);
    terminal_strategies_lab(&mut f);
    hand_built(&mut f);
    messages(&mut f);
    let index = import(
        "./index",
        include_str!("../../../dashboard/types/index.ts"),
        &f.body,
    );
    let lab = import(
        "./lab",
        include_str!("../../../dashboard/types/lab.ts"),
        &f.body,
    );
    f.body = format!(
        "// Generated by crates/dashboard_api/tests/contract.rs. Do not edit.\n// Regenerate: {REGENERATE}\n\n{index}{lab}{}",
        f.body
    );
    f
}

#[test]
fn fixture_is_up_to_date() {
    let fresh = render().body;
    if std::env::var_os("UPDATE_CONTRACT").is_some() {
        std::fs::write(FIXTURE, &fresh).expect("write the fixture");
    }
    let stored = std::fs::read_to_string(FIXTURE)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    let differs = stored.lines().zip(fresh.lines()).position(|(a, b)| a != b);
    assert!(
        stored == fresh,
        "dashboard/types/contract.fixture.ts is stale (first different line: {}). Regenerate it with:\n  {REGENERATE}",
        differs.map_or_else(|| stored.lines().count().min(fresh.lines().count()) + 1, |i| i + 1),
    );
}

#[test]
fn every_dto_has_a_sample() {
    let rendered = render().rendered;
    let sources = [
        include_str!("../src/serializers.rs"),
        include_str!("../src/lab.rs"),
    ];
    let missing: Vec<&str> = sources
        .iter()
        .flat_map(|source| source.lines())
        .filter_map(|line| {
            line.strip_prefix("pub struct ")
                .or_else(|| line.strip_prefix("pub enum "))
        })
        .filter_map(|rest| rest.split(|c: char| !c.is_ascii_alphanumeric()).next())
        .filter(|name| !rendered.contains(name))
        .collect();
    assert!(
        missing.is_empty(),
        "DTOs without a sample in tests/contract.rs: {missing:?}"
    );
}
