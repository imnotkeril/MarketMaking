//! Binance spot SBE (Simple Binary Encoding) market data (plan LAT-09 "SBE feed"): decoder, mapping (CODE-01) and the
//! connected feed (CODE-05, `feed.rs`). Built with the `sbe` cargo feature (off by default).
//!
//! Why: LAT-09a measured JSON parse plus book apply at more than 80 % of the ~90 us tick path. An SBE frame is read in
//! place ([`decode()`]: header, template dispatch, repeating groups, var data) and only the values the book needs are
//! turned into [`rust_decimal::Decimal`] ([`map`]), into the same types the JSON feeds produce.
//!
//! # Schema
//! `stream_1_0.xml` next to this file, byte for byte as published (SHA-256 `6ea32846...0a1f7`):
//! <https://github.com/binance/binance-spot-api-docs/blob/master/sbe/schemas/stream_1_0.xml>, last changed upstream in
//! commit `bed5d358` (2025-02-28), fetched 2026-12-22. Package `spot_stream`, schema id 1, version 0, semantic version
//! 5.2, little endian. A test reads the file and checks that the template ids, block lengths and group encodings in
//! [`mod@decode`] still match it: when Binance publishes a new schema, vendor it over this one and that test says what
//! moved. Stream docs: `sbe-market-data-streams.md` in the same repository.
//!
//! | Stream | Template | Message | Speed |
//! |---|---|---|---|
//! | `<symbol>@trade` | 10000 | `TradesStreamEvent` | real time |
//! | `<symbol>@bestBidAsk` | 10001 | `BestBidAskStreamEvent` | real time, auto-culled under load |
//! | `<symbol>@depth20` | 10002 | `DepthSnapshotStreamEvent` | 50 ms |
//! | `<symbol>@depth` | 10003 | `DepthDiffStreamEvent` | 10 ms (JSON: 100 ms) |
//!
//! # The connected feed
//! `feed.rs` (venue rules and the Binance page they come from are in its module doc): socket with the Ed25519 key from
//! the environment variable `BINANCE_SBE_API_KEY`, REST snapshot, book kept by
//! `platform::terminal::book::DepthSync` with the spot rule, published on the same bus as the JSON feed, so
//! `legacy_spot` handles both alike. Selected by `connectors::spot_md::SpotMdFormat` (`binance_spot_md: json | sbe` in
//! `config/strategies.yaml`, `ConnectorConfig::spot_md`).
//!
//! A frame that does not decode or map is skipped and counted, as the JSON parsers skip text they cannot read.
//! `UnknownTemplate` or `SchemaId` on every frame means Binance moved the schema: vendor the new file.

pub mod decode;
pub(crate) mod feed;
pub mod map;

pub use decode::{
    decode, BestBidAskEvent, DepthDiffEvent, DepthSnapshotEvent, Levels, MessageHeader, RawLevel, RawTrade, SbeError,
    SbeMessage, Trades, TradesEvent,
};
pub use map::decimal;

#[cfg(test)]
pub(crate) mod tests;
