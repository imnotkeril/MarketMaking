//! Which wire format Binance spot market data is decoded from, JSON or SBE (CODE-04, plan LAT-09 "SBE feed").
//!
//! The switch and the plumbing from a received frame to the decoder, nothing that talks to the venue:
//!
//! - [`SpotMdFormat`]: `json` (default, what every spot feed does today) or `sbe` (Simple Binary Encoding,
//!   [`super::binance_sbe`]). It is a config value (`binance_spot_md` of `config/strategies.yaml`, and
//!   [`super::ConnectorConfig::spot_md`]). `sbe` exists only in a build with the cargo feature `sbe`:
//!   [`SpotMdFormat::ensure_available`] turns it into a startup error that names the feature when it is missing, so
//!   a binary never runs JSON while the config says SBE.
//! - [`SpotMdDecoder`]: a frame ([`Frame::Text`] from a JSON socket, [`Frame::Binary`] from an SBE socket) in, one
//!   [`SpotMdMsg`] out, whatever the format: a depth diff for [`crate::platform::terminal::book::DepthSync`] (rule
//!   [`crate::platform::terminal::book::DepthRule::Spot`]), a touch, a top-20 book or trades. The JSON arm reads the
//!   same Binance spot payloads as the existing feeds (`depthUpdate`, `bookTicker`, partial depth, `trade`; raw or in
//!   the combined-stream envelope), so both formats of the same data decode to equal messages (tests).
//!
//! What is not here: the SBE socket (needs the owner's Ed25519 API key, see [`super::binance_sbe`] "Plugging in a
//! connected feed"). [`super::LegacySpot`] with `sbe` therefore refuses to subscribe with an explicit error instead of
//! falling back to JSON.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::market::{BookSnapshot, TradePrint};
use shared_core::types::{BotError, Level, Side};

use super::binance_depth::DepthDiff;
use super::de_dec;
use super::legacy_spot::RawTicker;

/// Whether this build contains the SBE decoder (cargo feature `sbe`).
pub const SBE_COMPILED: bool = cfg!(feature = "sbe");

/// Wire format of Binance spot market data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpotMdFormat {
    /// Text frames, as today.
    #[default]
    Json,
    /// Binary frames of `stream_1_0.xml`; needs the cargo feature `sbe`.
    Sbe,
}

impl SpotMdFormat {
    /// The config spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Sbe => "sbe",
        }
    }

    /// Fails at startup, with the way out, when this build cannot decode the format.
    ///
    /// # Errors
    /// [`BotError::ConfigError`] for `sbe` in a build without the cargo feature `sbe`.
    pub fn ensure_available(self) -> Result<(), BotError> {
        match self {
            Self::Sbe if !SBE_COMPILED => Err(BotError::ConfigError(
                "Binance spot market data format `sbe` is not compiled into this binary: build bot_core with \
                 `--features sbe`, or set the format to `json`"
                    .into(),
            )),
            _ => Ok(()),
        }
    }
}

impl fmt::Display for SpotMdFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SpotMdFormat {
    type Err = BotError;

    fn from_str(s: &str) -> Result<Self, BotError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "sbe" => Ok(Self::Sbe),
            other => Err(BotError::ConfigError(format!("unknown Binance spot market data format {other:?}: expected json or sbe"))),
        }
    }
}

/// One received websocket frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame<'a> {
    Text(&'a str),
    Binary(&'a [u8]),
}

impl Frame<'_> {
    const fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Binary(_) => "binary",
        }
    }
}

/// What a market-data frame carried, in the types the rest of the platform already uses.
#[derive(Debug, Clone, PartialEq)]
pub enum SpotMdMsg {
    /// `<symbol>@depth`: a diff for the book builder. Spot has no `pu`; `prev` is `U - 1`.
    Diff(DepthDiff),
    /// `<symbol>@bookTicker` / `@bestBidAsk`: a one-level book that carries its update id.
    Top(BookSnapshot),
    /// `<symbol>@depth20`: the top-20 book with its update id.
    Book(BookSnapshot),
    /// `<symbol>@trade`: prints that matched at `ts`.
    Trades { ts: DateTime<Utc>, prints: Vec<TradePrint> },
    /// Text that is no market data: a subscription answer, a shutdown notice. Handled by the socket layer.
    Control,
}

/// A frame that cannot be decoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpotMdError {
    /// A text frame on an SBE decoder is [`SpotMdMsg::Control`]; a binary one on a JSON decoder is this.
    #[error("{format} decoder got a {frame} frame")]
    WrongFrame { format: SpotMdFormat, frame: &'static str },
    #[error("json frame: {0}")]
    Json(String),
    #[error("sbe frame: {0}")]
    Sbe(String),
    /// Built with an `sbe` decoder in a binary without the feature; [`SpotMdDecoder::new`] never lets it happen.
    #[error("sbe is not compiled into this binary")]
    SbeNotCompiled,
}

/// Decodes the frames of one Binance spot socket in the configured format.
#[derive(Debug, Clone, Copy)]
pub struct SpotMdDecoder {
    format: SpotMdFormat,
}

impl SpotMdDecoder {
    /// # Errors
    /// [`BotError::ConfigError`] when this build cannot decode `format` ([`SpotMdFormat::ensure_available`]).
    pub fn new(format: SpotMdFormat) -> Result<Self, BotError> {
        format.ensure_available()?;
        Ok(Self { format })
    }

    #[must_use]
    pub const fn format(&self) -> SpotMdFormat {
        self.format
    }

    /// Decodes one frame. A frame that is not data of this format is an error the caller counts and skips, as the
    /// JSON feeds skip text they cannot read.
    ///
    /// # Errors
    /// [`SpotMdError`].
    pub fn decode(&self, frame: Frame<'_>) -> Result<SpotMdMsg, SpotMdError> {
        match (self.format, frame) {
            (SpotMdFormat::Json, Frame::Text(text)) => decode_json(text),
            (SpotMdFormat::Sbe, Frame::Binary(bytes)) => decode_sbe(bytes),
            // An SBE socket answers its subscriptions and announces its shutdown in text.
            (SpotMdFormat::Sbe, Frame::Text(_)) => Ok(SpotMdMsg::Control),
            (format, frame) => Err(SpotMdError::WrongFrame { format, frame: frame.kind() }),
        }
    }
}

#[cfg(feature = "sbe")]
fn decode_sbe(bytes: &[u8]) -> Result<SpotMdMsg, SpotMdError> {
    use super::binance_sbe::{decode, SbeError, SbeMessage};
    let err = |e: SbeError| SpotMdError::Sbe(e.to_string());
    Ok(match decode(bytes).map_err(err)? {
        SbeMessage::DepthDiff(d) => SpotMdMsg::Diff(d.to_depth_diff().map_err(err)?),
        SbeMessage::BestBidAsk(b) => SpotMdMsg::Top(b.to_top().map_err(err)?),
        SbeMessage::DepthSnapshot(s) => SpotMdMsg::Book(s.to_book().map_err(err)?),
        SbeMessage::Trades(t) => SpotMdMsg::Trades { ts: t.transact_time().map_err(err)?, prints: t.to_prints().map_err(err)? },
    })
}

#[cfg(not(feature = "sbe"))]
const fn decode_sbe(_bytes: &[u8]) -> Result<SpotMdMsg, SpotMdError> {
    Err(SpotMdError::SbeNotCompiled)
}

// ---------------------------------------------------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------------------------------------------------

type Pairs = Vec<(Decimal, Decimal)>;

/// `depthUpdate` of `<symbol>@depth` (spot: no `pu`).
#[derive(Deserialize)]
struct RawDiff {
    /// Event time, ms.
    #[serde(rename = "E")]
    event_ms: i64,
    #[serde(rename = "U")]
    first: u64,
    u: u64,
    b: Pairs,
    a: Pairs,
}

/// `trade`.
#[derive(Deserialize)]
struct RawTrade {
    t: u64,
    #[serde(rename = "T")]
    time_ms: i64,
    #[serde(deserialize_with = "de_dec")]
    p: Decimal,
    #[serde(deserialize_with = "de_dec")]
    q: Decimal,
    /// The buyer is the maker: the aggressor sold.
    m: bool,
}

/// Partial book of `<symbol>@depth20`.
#[derive(Deserialize)]
struct RawPartial {
    #[serde(rename = "lastUpdateId")]
    last_update_id: u64,
    bids: Pairs,
    asks: Pairs,
}

fn levels(v: Pairs) -> Vec<Level> {
    v.into_iter().map(|(p, q)| Level::new(p, q)).collect()
}

fn decode_json(text: &str) -> Result<SpotMdMsg, SpotMdError> {
    let err = |e: &dyn fmt::Display| SpotMdError::Json(e.to_string());
    let mut v: serde_json::Value = serde_json::from_str(text).map_err(|e| err(&e))?;
    // Combined streams wrap the payload; raw streams do not.
    let wrapped = v.get("stream").is_some();
    if let Some(data) = v.get_mut("data").filter(|_| wrapped).map(serde_json::Value::take) {
        v = data;
    }
    let kind = v.get("e").and_then(serde_json::Value::as_str).map(str::to_owned);
    match kind.as_deref() {
        Some("depthUpdate") => {
            let d: RawDiff = serde_json::from_value(v).map_err(|e| err(&e))?;
            if d.first == 0 || d.u < d.first {
                return Err(SpotMdError::Json(format!("bad update ids U={} u={}", d.first, d.u)));
            }
            Ok(SpotMdMsg::Diff(DepthDiff { first: d.first, last: d.u, prev: d.first - 1, ts: d.event_ms, bids: d.b, asks: d.a }))
        }
        Some("trade") => {
            let t: RawTrade = serde_json::from_value(v).map_err(|e| err(&e))?;
            let ts = DateTime::from_timestamp_millis(t.time_ms).ok_or_else(|| err(&format!("bad trade time {}", t.time_ms)))?;
            let aggressor = if t.m { Side::Sell } else { Side::Buy };
            Ok(SpotMdMsg::Trades { ts, prints: vec![TradePrint { price: t.p, qty: t.q, aggressor, trade_id: t.t.to_string() }] })
        }
        _ if v.get("lastUpdateId").is_some() => {
            let p: RawPartial = serde_json::from_value(v).map_err(|e| err(&e))?;
            Ok(SpotMdMsg::Book(BookSnapshot { bids: levels(p.bids), asks: levels(p.asks), sequence: Some(p.last_update_id) }))
        }
        _ if v.get("u").is_some() && v.get("b").is_some() && v.get("a").is_some() => {
            let t: RawTicker = serde_json::from_value(v).map_err(|e| err(&e))?;
            Ok(SpotMdMsg::Top(t.top()))
        }
        _ => Ok(SpotMdMsg::Control),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    const DIFF: &str = r#"{"e":"depthUpdate","E":1766390400123,"s":"BTCUSDT","U":64000000001,"u":64000000006,"b":[["87654.31","0.00000000"]],"a":[["87654.32","0.00300000"],["87654.33","0.87654300"]]}"#;
    const TICKER: &str = r#"{"u":64000000006,"s":"BTCUSDT","b":"87654.31","B":"0.00125000","a":"87654.32","A":"0.00300000"}"#;
    const PARTIAL: &str = r#"{"lastUpdateId":64000000010,"bids":[["87654.31","0.00125000"],["87654.30","0.41000000"]],"asks":[["87654.32","0.00300000"]]}"#;
    const TRADE: &str = r#"{"e":"trade","E":1766390400123,"s":"BTCUSDT","t":5123456789,"p":"87654.32","q":"0.00150","T":1766390400123,"m":true,"M":true}"#;

    fn json() -> SpotMdDecoder {
        SpotMdDecoder::new(SpotMdFormat::Json).unwrap()
    }

    fn text(s: &str) -> Frame<'_> {
        Frame::Text(s)
    }

    #[test]
    fn should_default_to_json() {
        assert_eq!(SpotMdFormat::default(), SpotMdFormat::Json);
        assert_eq!(crate::platform::connectors::ConnectorConfig::default().spot_md, SpotMdFormat::Json);
        assert_eq!(SpotMdFormat::Json.to_string(), "json");
        assert_eq!(SpotMdFormat::Sbe.to_string(), "sbe");
    }

    #[test]
    fn should_parse_the_config_spelling() {
        for (s, f) in [("json", SpotMdFormat::Json), ("SBE", SpotMdFormat::Sbe), (" Sbe ", SpotMdFormat::Sbe)] {
            assert_eq!(s.parse::<SpotMdFormat>().unwrap(), f, "{s:?}");
        }
        let e = "protobuf".parse::<SpotMdFormat>().unwrap_err().to_string();
        assert!(e.contains("expected json or sbe"), "{e}");
        assert!("".parse::<SpotMdFormat>().is_err());
    }

    #[test]
    fn should_read_the_format_from_yaml() {
        use config::{Config, File, FileFormat};
        #[derive(Deserialize)]
        struct Cfg {
            #[serde(default)]
            binance_spot_md: SpotMdFormat,
        }
        let read = |y: &str| -> Result<Cfg, String> {
            Config::builder().add_source(File::from_str(y, FileFormat::Yaml)).build().and_then(Config::try_deserialize).map_err(|e| e.to_string())
        };
        assert_eq!(read("other: 1").unwrap().binance_spot_md, SpotMdFormat::Json, "absent: json");
        assert_eq!(read("binance_spot_md: json").unwrap().binance_spot_md, SpotMdFormat::Json);
        assert_eq!(read("binance_spot_md: sbe").unwrap().binance_spot_md, SpotMdFormat::Sbe);
        assert!(read("binance_spot_md: xml").is_err());
    }

    #[test]
    fn should_always_have_json() {
        assert!(SpotMdFormat::Json.ensure_available().is_ok());
        assert!(SpotMdDecoder::new(SpotMdFormat::Json).is_ok());
    }

    #[cfg(not(feature = "sbe"))]
    #[test]
    fn should_refuse_sbe_at_startup_without_the_feature() {
        let e = SpotMdFormat::Sbe.ensure_available().unwrap_err();
        assert!(matches!(e, BotError::ConfigError(_)));
        let msg = e.to_string();
        assert!(msg.contains("--features sbe") && msg.contains("json"), "names the feature and the way out: {msg}");
        assert!(SpotMdDecoder::new(SpotMdFormat::Sbe).is_err());
        assert!(!SBE_COMPILED);
    }

    #[cfg(feature = "sbe")]
    #[test]
    fn should_accept_sbe_with_the_feature() {
        assert!(SBE_COMPILED);
        assert!(SpotMdFormat::Sbe.ensure_available().is_ok());
        assert_eq!(SpotMdDecoder::new(SpotMdFormat::Sbe).unwrap().format(), SpotMdFormat::Sbe);
    }

    #[test]
    fn should_decode_each_json_stream() {
        let d = json();
        let SpotMdMsg::Diff(diff) = d.decode(text(DIFF)).unwrap() else { panic!("diff") };
        assert_eq!((diff.first, diff.last, diff.prev, diff.ts), (64_000_000_001, 64_000_000_006, 64_000_000_000, 1_766_390_400_123));
        assert_eq!(diff.bids, vec![(dec!(87654.31), dec!(0))]);
        assert_eq!(diff.asks, vec![(dec!(87654.32), dec!(0.003)), (dec!(87654.33), dec!(0.876543))]);

        let SpotMdMsg::Top(top) = d.decode(text(TICKER)).unwrap() else { panic!("top") };
        assert_eq!(top.sequence, Some(64_000_000_006));
        assert_eq!((top.bids[0].price, top.asks[0].size), (dec!(87654.31), dec!(0.003)));

        let SpotMdMsg::Book(book) = d.decode(text(PARTIAL)).unwrap() else { panic!("book") };
        assert_eq!((book.sequence, book.bids.len(), book.asks.len()), (Some(64_000_000_010), 2, 1));

        let SpotMdMsg::Trades { ts, prints } = d.decode(text(TRADE)).unwrap() else { panic!("trades") };
        assert_eq!(ts.timestamp_millis(), 1_766_390_400_123);
        assert_eq!(prints, vec![TradePrint { price: dec!(87654.32), qty: dec!(0.0015), aggressor: Side::Sell, trade_id: "5123456789".into() }]);
    }

    #[test]
    fn should_unwrap_the_combined_stream_envelope() {
        let wrapped = format!(r#"{{"stream":"btcusdt@depth","data":{DIFF}}}"#);
        assert_eq!(json().decode(text(&wrapped)).unwrap(), json().decode(text(DIFF)).unwrap());
        let wrapped = format!(r#"{{"stream":"btcusdt@bookTicker","data":{TICKER}}}"#);
        assert_eq!(json().decode(text(&wrapped)).unwrap(), json().decode(text(TICKER)).unwrap());
    }

    #[test]
    fn should_pass_json_control_frames_and_reject_garbage() {
        let d = json();
        assert_eq!(d.decode(text(r#"{"result":null,"id":1}"#)), Ok(SpotMdMsg::Control));
        assert_eq!(d.decode(text(r#"{"e":"kline","k":{}}"#)), Ok(SpotMdMsg::Control));
        assert!(matches!(d.decode(text("not json")), Err(SpotMdError::Json(_))));
        assert!(matches!(d.decode(text(r#"{"e":"depthUpdate","U":1}"#)), Err(SpotMdError::Json(_))), "missing fields");
        assert!(matches!(d.decode(text(&DIFF.replace("\"U\":64000000001", "\"U\":0"))), Err(SpotMdError::Json(m)) if m.contains("bad update ids")));
        assert!(matches!(d.decode(text(&DIFF.replace("\"u\":64000000006", "\"u\":5"))), Err(SpotMdError::Json(_))), "u < U");
    }

    #[test]
    fn should_reject_a_binary_frame_on_a_json_decoder() {
        let e = json().decode(Frame::Binary(&[0x12, 0x00])).unwrap_err();
        assert_eq!(e, SpotMdError::WrongFrame { format: SpotMdFormat::Json, frame: "binary" });
        assert_eq!(e.to_string(), "json decoder got a binary frame");
    }

    #[cfg(feature = "sbe")]
    mod sbe {
        use super::*;
        use crate::platform::connectors::binance_sbe::tests::{BBA_FRAME, DIFF_FRAME, SNAPSHOT_FRAME, TRADES_FRAME};

        fn sbe() -> SpotMdDecoder {
            SpotMdDecoder::new(SpotMdFormat::Sbe).unwrap()
        }

        fn bin(b: &[u8]) -> Frame<'_> {
            Frame::Binary(b)
        }

        /// The fixtures are the same data as the JSON strings above, so the two formats must agree.
        #[test]
        fn should_decode_each_sbe_frame_to_what_the_json_frame_of_the_same_data_gives() {
            assert_eq!(sbe().decode(bin(&BBA_FRAME)).unwrap(), json().decode(text(TICKER)).unwrap());
            assert_eq!(sbe().decode(bin(&SNAPSHOT_FRAME)).unwrap(), json().decode(text(PARTIAL)).unwrap());
            assert_eq!(sbe().decode(bin(&DIFF_FRAME)).unwrap(), json().decode(text(DIFF)).unwrap());
        }

        #[test]
        fn should_decode_sbe_trades_like_the_json_trade() {
            let SpotMdMsg::Trades { ts, prints } = sbe().decode(bin(&TRADES_FRAME)).unwrap() else { panic!("trades") };
            assert_eq!(ts.timestamp_micros(), 1_766_390_400_123_400, "SBE keeps the microseconds");
            let SpotMdMsg::Trades { prints: from_json, .. } = json().decode(text(TRADE)).unwrap() else { panic!("trades") };
            // The first SBE trade is the JSON one (id 5_123_456_789, 87654.32, 0.00150, buyer is maker).
            assert_eq!(prints.len(), 2);
            assert_eq!(prints[0], from_json[0]);
            assert_eq!(prints[1].aggressor, Side::Buy);
        }

        #[test]
        fn should_pass_text_frames_of_an_sbe_socket_as_control() {
            assert_eq!(sbe().decode(text(r#"{"result":null,"id":1}"#)), Ok(SpotMdMsg::Control));
        }

        #[test]
        fn should_report_malformed_sbe_frames_without_panicking() {
            for cut in 0..DIFF_FRAME.len() {
                assert!(matches!(sbe().decode(bin(&DIFF_FRAME[..cut])), Err(SpotMdError::Sbe(_))), "cut {cut}");
            }
            let mut bad = DIFF_FRAME;
            bad[2] = 0x7f; // template id
            assert!(matches!(sbe().decode(bin(&bad)), Err(SpotMdError::Sbe(_))));
        }

        /// Selected format -> decoder -> book builder with the spot rule: a diff that starts at `lastUpdateId + 1` bridges
        /// the snapshot without a second one.
        #[test]
        fn should_feed_the_book_builder_through_the_selected_decoder() {
            use crate::platform::connectors::binance_depth::DepthSnapshot;
            use crate::platform::terminal::book::{DepthRule, DepthSync, Outcome};
            let snap = |id| DepthSnapshot { last_update_id: id, ts: 1, bids: vec![(dec!(87654.31), dec!(0.00125))], asks: vec![(dec!(87654.32), dec!(0.003))] };
            for (decoder, frame) in [(sbe(), DIFF_FRAME.to_vec()), (json(), DIFF.as_bytes().to_vec())] {
                let frame = if decoder.format() == SpotMdFormat::Sbe { Frame::Binary(&frame) } else { Frame::Text(std::str::from_utf8(&frame).unwrap()) };
                let SpotMdMsg::Diff(diff) = decoder.decode(frame).unwrap() else { panic!("diff") };
                let mut spot = DepthSync::new(DepthRule::Spot);
                spot.on_snapshot(&snap(64_000_000_000));
                assert_eq!(spot.on_diff(diff.clone()), Outcome::Synced, "{}: U = id + 1 bridges on spot", decoder.format());
                assert_eq!(spot.book().last_update_id(), 64_000_000_006);
                let mut usdm = DepthSync::default();
                usdm.on_snapshot(&snap(64_000_000_000));
                assert!(matches!(usdm.on_diff(diff), Outcome::Gap(_)), "the USD-M rule would ask for another snapshot");
            }
        }
    }
}
