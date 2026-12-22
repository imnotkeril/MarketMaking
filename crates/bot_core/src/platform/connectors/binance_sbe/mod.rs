//! Binance spot SBE (Simple Binary Encoding) market data: decoder and mapping only (CODE-01, plan LAT-09 "SBE feed").
//! Built with the `sbe` cargo feature (off by default). No socket, no key, no venue call here.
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
//! # Plugging in a connected feed (not built: needs the owner's Ed25519 API key)
//! 1. Socket: `wss://stream-sbe.binance.com:9443/stream?streams=<sym>@bestBidAsk/<sym>@depth/<sym>@trade` (symbol
//!    lowercase), opened with the header `X-MBX-APIKEY: <Ed25519 API key>`; no signature, no permission on the key.
//!    Market data comes in binary frames, one SBE message per frame with no envelope (the template id names the
//!    stream, `symbol` the instrument). Subscription answers and `serverShutdown` come as JSON text frames. The server
//!    pings every 20 s (tungstenite answers by itself) and drops every connection after 24 h, so reconnect on
//!    `serverShutdown` and on close, as `run_ws` already does for the JSON sockets.
//! 2. Each binary frame: `decode(&bytes)`, then by message:
//!    - `DepthDiff(d)` -> [`DepthDiffEvent::to_depth_diff`] -> `DepthMsg::Diff` into the book task
//!      (`platform::terminal::book::DepthSync::on_diff`), seeded by the REST `/api/v3/depth?limit=1000` snapshot as now.
//!      `prev` is set to `U - 1`, so the builder's chain check is the spot rule and the builder stays as it is.
//!    - `BestBidAsk(b)` -> [`BestBidAskEvent::to_top`] in place of the `bookTicker` parser's output, into the
//!      `legacy_spot` relay that orders touches by update id; or [`BestBidAskEvent::to_bbo`] directly.
//!    - `Trades(t)` -> [`TradesEvent::to_prints`] (platform) or [`TradesEvent::to_trades`] (legacy bus).
//!    - `DepthSnapshot(s)` -> [`DepthSnapshotEvent::to_book`] or [`DepthSnapshotEvent::to_orderbook`].
//!
//!    [`SbeMessage::push_md_events`] does the platform mapping of the last three in one call.
//! 3. A frame that does not decode or map is skipped and counted, as the JSON parsers skip text they cannot read.
//!    `UnknownTemplate` or `SchemaId` on every frame means Binance moved the schema: vendor the new file.
//! 4. The book builder: create it with `DepthSync::new(DepthRule::Spot)` (CODE-04). The spot rule drops a diff with
//!    `u <= lastUpdateId`, bridges the snapshot with the first diff that has `U <= lastUpdateId + 1 <= u` and chains
//!    later diffs by `U == previous u + 1`; the USD-M rule (the `DepthSync::default()`) would ask for a second snapshot
//!    when the first diff starts exactly at `lastUpdateId + 1`.
//! 5. Selection: `connectors::spot_md::SpotMdFormat` (`binance_spot_md: json | sbe` in `config/strategies.yaml`,
//!    `ConnectorConfig::spot_md`) and `SpotMdDecoder`, which turns a received frame into one `SpotMdMsg` in either
//!    format (steps 2 and 3 above in one call). `LegacySpot` with `sbe` refuses to subscribe until the socket exists.

pub mod decode;
pub mod map;

pub use decode::{
    decode, BestBidAskEvent, DepthDiffEvent, DepthSnapshotEvent, Levels, MessageHeader, RawLevel, RawTrade, SbeError,
    SbeMessage, Trades, TradesEvent,
};
pub use map::decimal;

#[cfg(test)]
pub(crate) mod tests;
