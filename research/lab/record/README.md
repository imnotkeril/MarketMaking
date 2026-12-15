# Binance USD-M perps deep-book recorder (F4-14)

Copy of the LAT-02 spot recorder (`research/latency/record`) for the F4 Lab density
hypotheses. Separate process, public market data only, no keys, no orders, no database.
SOLUSDT, XRPUSDT, DOGEUSDT, LINKUSDT, SUIUSDT perpetuals: raw `trade`, `depth@100ms` diffs and
REST depth snapshots (1000 levels, the USD-M maximum) every hour.

Run from this folder (own compose project `mm-record-perps`, container `mm-record-perps`;
nothing of the main stack or of `mm-record` is touched):

```powershell
docker compose up -d --build
```

```powershell
docker compose logs --tail 50
```

```powershell
python check.py
```

```powershell
docker compose stop
```

`stop` is remembered: after it the recorder stays down until `up -d`. Otherwise it restarts
by itself after a crash and when Docker starts again. Docker Desktop itself must be running.

## Files (`D:/mm-record-perps/data`, set `PERPS_DATA` to move it)

- `YYYYMMDD/<symbol>-<trade|depth>-<YYYYMMDD-HH>-<run>.jsonl.zst`: UTC hour of receipt. A file
  is a chain of zstd frames, one per 5 s, so a hard kill loses at most the last 5 s;
  `check.py` skips a torn tail. `run` is the process start, a restart opens new files.
- Line: `{"r": receive time ns, "m": monotonic ns, "d": raw payload}`. `r` is the container
  (WSL) clock, not the Windows clock. Exchange times `E` / `T` are in **milliseconds** (USD-M
  has no microsecond option). REST snapshot line: `"snap"` instead of `"d"`.
- Every hourly depth file holds a snapshot, so it can be rebuilt on its own (rule below).
- `meta-YYYYMMDD.jsonl`: start / stop, connect / disconnect, handovers, gaps, snapshots,
  disk stops, and every minute the clock offset (`exchange_minus_local_ms`) and counts.

## USD-M book rule (differs from spot)

Update ids are not contiguous per symbol. Each diff carries `U` (first id), `u` (last id) and
`pu` (the `u` of the previous diff of the same symbol); the chain is `pu == last u`.
To rebuild: take a snapshot with `lastUpdateId` L, skip diffs with `u <= L`, the first one
applied must have `pu <= L` (Binance: `U <= L <= u`), every later one `pu == last u`. A break
means lost updates: wait for the next snapshot. Sizes in a diff are absolute (0 = level gone).
Levels beyond the 1000 of a snapshot only appear once a diff touches them.

## Behaviour

- Endpoint `wss://fstream.binance.com/public/stream` (USD-M routes depth and trade through
  `/public` since 2026-04; `aggTrade` is on `/market` and is not recorded). REST
  `https://fapi.binance.com/fapi/v1/depth?limit=1000` (weight 20).
- Gap rules: trade ids `t` are contiguous, depth follows the `pu` chain. A depth gap triggers
  a new snapshot. A snapshot is kept only if `lastUpdateId >= pu` of the first diff of its
  file, else it is fetched again.
- Reconnect backoff 1 to 60 s; a socket silent for 30 s is dropped. Every 23 h (and on
  `serverShutdown`) a second socket takes over before the first closes, so no gap.
- Disk: recording stops when free space on D: is under `MIN_FREE_GB` (25) or the data passes
  `MAX_DATA_GB` (60), and resumes when there is room (no rotation: nothing is deleted).
- `bookTicker` is left out on purpose: about 11.6 GB a day raw for the five symbols, while
  the rebuilt depth book already gives the top of book every 100 ms.

## check.py

Id gaps (explained when a start, disconnect, stop or disk event lies within 10 s), reconnects,
rows and MB per kind and per UTC day, days to the 60 GB cap, clock offset, longest silence,
book depth in bps from mid. Book test: the book of each symbol is rebuilt continuously from
its first snapshot; every later snapshot is rolled forward through the diffs to the same `u`
and its top 10 levels a side must equal the continuous book. Ends with `CHECK PASS` (exit 0)
or `CHECK FAIL` (exit 1: an unexplained gap or a different book).
`python -m pytest research/lab/record/test_check.py` tests the book rule on synthetic diffs.
