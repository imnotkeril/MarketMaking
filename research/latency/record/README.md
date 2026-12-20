# Binance spot recorder (LAT-02 + BIG-01)

Separate process, public market data only, no keys, no database. BTCUSDT and ETHUSDT:
raw `bookTicker`, `trade`, `depth@100ms` diffs and REST depth snapshots (5000 levels).

Run from this folder:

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

## Files (`data/`, git-ignored)

- `YYYYMMDD/<symbol>-<bookTicker|trade|depth>-<YYYYMMDD-HH>-<run>.jsonl.zst`: UTC hour of
  receipt. A file is a chain of zstd frames, one per 5 s, so a hard kill loses at most the
  last 5 s; `check.py` skips a torn tail. `run` is the process start, a restart opens new files.
- Line: `{"r": receive time ns, "m": monotonic ns, "d": raw payload}`. `r` is the container
  (WSL) clock, not the Windows clock. Exchange times `E` / `T` are in **microseconds**;
  `bookTicker` has only the update id `u`. REST snapshot line: `"snap"` instead of `"d"`.
- Every hourly depth file holds a snapshot, so it can be rebuilt on its own: apply the
  snapshot, then every diff with `u > lastUpdateId`, including those written before it.
- `meta-YYYYMMDD.jsonl`: start / stop, connect / disconnect, handovers, gaps, snapshots,
  disk stops, and every minute the clock offset (`exchange_minus_local_ms`) and counts.

## Behaviour

- Gap rules: trade ids and depth `U`/`u` are contiguous. `bookTicker` has no contiguity, its
  holes are only visible as disconnects. A depth gap triggers a new snapshot.
- Reconnect backoff 1 to 60 s; a socket silent for 30 s is dropped. Every 23 h (and on
  `serverShutdown`) a second socket takes over before the first closes, so no gap.
- Disk: recording stops when free space is under `MIN_FREE_GB` (25) or `data/` passes
  `MAX_DATA_GB` (90), and resumes when there is room. About 0.6 GB a day in a calm hour.

## BIG-01 queue share on real orders

`queue_real.py --data <path to data> --window <since>,<until> ...` compares the price of every real `mm` paper order
on `binance_spot` (`tm_orders`, read-only) with the rebuilt book at its creation time and reports the share resting beyond
the top 20 / 100 / 1000 / 5000 levels (queue unknown). Result 2026-12-20, 4 windows of 1 h (12-15 01 and 15 UTC,
12-16 02, 12-17 08): BTC 97.6 / 76.7 / 0 / 0 %, ETH 89.9 / 7.7 / 0 / 0 %. The old proxy `queue_share.py` stays.
