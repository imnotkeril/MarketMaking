# MM-V01: public market-data recorder for MEXC spot (maker fee 0)

Goal: record a spot venue with zero or negative maker fee, so `mm_pro` can be replayed where fees do not eat the edge
(BIG-05: net < 0 in every cell on Binance spot). Step 1 only: recorder + replay reader. No run of `mm_pro` yet.
Paper only. Public websocket only: no key, no signature, no order endpoint, no `execution.mode: live`.

## Venue choice: MEXC spot

- Fee schedule, repo copy `config/fees/mexc_spot.yaml` (checked 2026-12-07): maker 0 bps on every pair, taker 5.0 bps
  (4.0 bps when fees are paid in MX).
- Re-checked 2026-12-21 on the venue's own page <https://www.mexc.com/fee>: ETH/USDT "Maker 0.0000%, Taker 0.0400%
  (0.0500% before the 20% MX discount)"; the page header gives the range "Maker 0.0000% ~ 0.0500%" and "0 Fees".
  Per-pair special rates exist (`makerCommission` / `takerCommission` of `/exchangeInfo`, see `connectors/mexc.rs`).
- Maker is **zero, not negative**: no rebate. Against Binance retail (maker 7.5-10 bps) the maker side is free; the taker
  side is 5 bps, so the exit/hedge leg still costs. The BIG-05 reopen condition (+1.2 bps gross, or an LP rebate above
  ~1.5 bps) is met on the maker leg only if quotes are not hedged by market orders. This task does not test it.
- No other candidate was recorded: negative maker fees on spot need an LP programme (volume, application), which is the
  owner's call (open item from the BIG-05 verdict).
- Websocket docs (context7 `/websites/mexc_api-docs_spot-v3`, <https://www.mexc.com/api-docs/spot-v3/websocket-market-streams>):
  endpoint `wss://wbs-api.mexc.com/ws`, **protobuf only** (`*.api.pb` channels), a connection lives at most 24 h, at most
  30 subscriptions per connection, the server drops a silent subscription after 1 minute, client may send ping.
  Schemas: <https://github.com/mexcdevelop/websocket-proto>.

## What was built

| Piece | Where |
|---|---|
| Tables `mdx_book`, `mdx_trades` (columns, keys, 1-day chunks, compress after 1 day, retention 30 days = `md_book` / `md_trades`) | `migrations/20260101000030_mdx.up.sql` (+ down) |
| Parser (hand-written protobuf wire reader, no new dependency), sampler, writer, socket loop | `crates/bot_core/src/persistence/mdx.rs` |
| Binary `record_mexc` (env `DATABASE_URL`, `MDX_SYMBOLS`, `MDX_DEPTH`, `MDX_SNAPSHOT_MS`) | `crates/bot_core/src/bin/record_mexc.rs` |
| Compose service `record-mexc`, **profile `mexc` (not started)**, log rotation 10m x 3 | `docker-compose.yml`, `Dockerfile.bot` |
| Replay reader: `MdSource::with_tables(Tables::Extra)`, `replay --source md --md-tables mdx`; recorded `mexc` -> instrument `mexc_spot:...`; connector `mexc_spot` (same connector, venue id `mexc_spot` = the fee file name) | `source_md.rs`, `bin/replay.rs`, `connectors/mexc.rs` |
| Two research instances (BIG-04 toxkeep set, MEXC fees) | `research/venue_v01/mmpro-mexc-{btc,eth}.yaml` |

Design notes:

- Separate tables, not `md_book` with `venue='mexc'`: the core replay (`backtest`, `mm_parity`, `golden` schema) and
  `Venue::ALL` (3 variants, hard-coded in many places) stay untouched. `venue` column = `mexc`, `symbol` = `BTC/USDT`
  (bot spelling), so queries and `MdSource` work as for `md_book`.
- Channels per symbol: `spot@public.limit.depth.v3.api.pb@<SYM>@20` (partial book, top 20, full snapshot on every push)
  and `spot@public.aggre.deals.v3.api.pb@100ms@<SYM>` (trades, all kept). 2 symbols = 4 of 30 subscriptions, one socket.
- Book rows: latest per symbol kept, written every `MDX_SNAPSHOT_MS` (250) only if the levels changed (same rule as the
  core recorder). `ts` = venue `sendTime`, `recv_ts` = local arrival.
- Trade rows: `ts` = deal time, `side` = `tradeType` (1 BUY, 2 SELL; verified on live frames: type 1 prints at the higher
  price of the pair, i.e. taker bought), `trade_id` = venue id. Not unique across reconnects, same as `md_trades`.
- The service applies the migration SQL itself at start (`CREATE ... IF NOT EXISTS`, idempotent; same pattern as
  `platform/recorder.rs`) and writes no `_sqlx_migrations` row, so older images of `platform`, `bot` etc. keep starting.
  Images built from this branch run the same idempotent file in their embedded migrator.
- Reconnect backoff 1 to 60 s, ping every 20 s, stall watchdog 45 s, planned reconnect after 23 h (a short gap there:
  there is no sequence number in the partial-depth channel to bridge two sockets).
- Writes: one transaction per second per batch; a failed batch is logged and dropped, never retried, nothing blocks the socket.

## Symbols and expected data rate

Symbols: BTCUSDT and ETHUSDT (the pairs `mm_pro` was tuned on; `mm_pro` instances in `research/venue_v01`).

Measured on 2026-12-21 against the real endpoint, 44 s into a scratch TimescaleDB (throwaway container, removed):

| | BTC/USDT | ETH/USDT |
|---|---|---|
| book rows | 88 (2.0 / s, venue pushes every 500 ms) | 88 |
| trade rows | 127 (2.9 / s) | 166 (3.8 / s) |

Short sample, calm minute: day averages will differ. Estimate per day: books 2 x 2 x 86,400 = ~345,600 rows,
trades ~620,000 rows.

Disk, from the live database today (compressed + recent uncompressed chunks): `md_book` 3,226 MB / 16.86 M rows =
~191 B/row (20 levels), `md_trades` 825 MB / 57.4 M rows = ~14.4 B/row.
- books 345,600 x 191 B = ~66 MB/day, trades 620,000 x 14.4 B = ~9 MB/day: **~75 MB/day compressed**, ~2.3 GB at the
  30-day retention. The newest day stays uncompressed (compression policy: 1 day): allow ~250-300 MB extra.
- CPU / memory: one process, parses ~15 messages/s. Negligible.
- To confirm after the first day: `SELECT venue, symbol, count(*) FROM mdx_book WHERE ts > now() - interval '1 day' GROUP BY 1,2;`
  and `hypertable_detailed_size('mdx_book')`.

## Checks (all on the worktree, container image `f332-rust:1.96`, `--offline`, pool volume `mm-build-3`)

- Unit tests of `mdx` (fixtures are two real frames recorded from the endpoint on 2026-12-21: 5 deals; a 20 + 20 level
  book): decode deals and book, rows in `md_book` spelling, truncated / unknown / text frames, symbol spelling, sampler
  (changed only, latest wins), subscription list + config validation. Replay tests: venue mapping of `mexc`, table names,
  `--md-tables` argument rules, `check_streams` for both table sets, `connectors::build("mexc_spot")`.
- End-to-end smoke on a scratch TimescaleDB (`timescale/timescaledb:latest-pg16`, removed afterwards): the real binary,
  45 s, SIGTERM stop, rows in both tables, 4 timescale jobs (compression + retention) registered for `mdx_*`.
- Test and clippy counts: see the end of this file.

## Start / stop (orchestrator 7 decides)

```powershell
docker compose up -d --build record-mexc
```

```powershell
docker compose logs --tail 20 record-mexc
```

```powershell
docker compose stop record-mexc
```

`--build` builds the image of this service only (the `Dockerfile.bot` build line gained `--bin record_mexc`); it does
not restart `platform`, `bot`, `bot-btc`. The log line `mexc recorder counters` appears once a minute.

## Replay on the recording (next step, not done here)

```text
replay --instance research/venue_v01/mmpro-mexc-btc.yaml --from <T> --to <T> --out <dir> --source md --md-tables mdx --db-url <url>
```

It needs recorded days first (>= 7 for a verdict, as for BIG-03/05). Caveats for that run: the 125 ms latency in the
instances is a placeholder (measure MEXC from this host: ping, REST `/time` round trip); `regime_source: computed`
(no recorded regimes on this venue); the book is top 20 per side at ~2 Hz, so queue position and touch-following are
far coarser than on the Binance `bookTicker` data of LAT-05, a bias towards optimistic fills should be assumed
(trades are 100 ms aggregates).

## Risks / open items

- MEXC REST `trades` was seen "Access Denied" from this host (hand-over 7); the websocket host is a different one and
  worked from this host today. If the socket is refused the service retries with backoff and logs `mexc socket lost`.
- Migration number 30 on purpose (other branches may take 26-29); gaps are fine for sqlx.
- Maker 0 is documented, taker 5 bps; `mm_pro` pays taker on every hedge/exit. A replay can still be net negative.

## Result (2026-12-21)

- `cargo test --workspace --offline`: **1500 passed, 0 failed, 72 ignored** (develop before: 1491 / 0 / 72).
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: clean.
- Commit on branch `claude/mm-v01-rebate-0f9d24`. Not pushed. `record-mexc` not started; nothing restarted or rebuilt.
- Leftovers: pool volume `mm-build-3` (created, build cache, kept for the pool); scratch DB container and `mm-scratch-v01` removed.
