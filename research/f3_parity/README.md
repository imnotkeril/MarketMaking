# F3 parity data and baselines

## Frozen data (F3-01, done 2026-12-12)

`md_book`, `md_trades` and `signals` are dropped after 30 days; the oldest parity window (2026-11-23) would go around
2026-12-23. `freeze.sh run` copied the 8 windows of `research/s3_backtest/windows.txt`, each from 60 min before its start, for
both symbols, into plain tables in schema `golden` of the main database (no hypertable, no retention).

| table | rows | size |
|---|---:|---:|
| golden.md_book | 4,641,120 | 5,342 MB |
| golden.md_trades | 18,073,510 | 1,830 MB |
| golden.signals | 402,091 | 64 MB |

- `golden.manifest` holds the row count and an order-independent digest per window, table and symbol (48 parts).
- `freeze.sh verify` compares golden with the manifest and with the source while the source still has the rows. Result on
  2026-12-12: 48 of 48 golden = source.
- `freeze.sh run` can be repeated: it only adds windows that are missing.
- Reader: same table and column names, so `search_path=golden` in the connection URL is enough:
  `postgres://.../mm_bot?options=-csearch_path%3Dgolden`.
- The daily `pg_dump` now contains this schema, so each of the 7 kept dumps grows with it.

Do not edit `golden` by hand; a difference shows up in `freeze.sh verify`.

## L1 baseline (done 2026-12-12)

`baseline_hashes.txt`: fills and sha256 of `fills.csv` without `fill_id` (random) for 16 runs, 8 windows x ETH/BTC. Binary of
commit cfdeeba (after S3-F1 deterministic replay, S3-F2 and S3-F3). Honest paper profile, warmup 30 min, `--loss-halt off`, so
every run covers its whole window.

```
bash research/f3_parity/baseline.sh build     # backtest of the current checkout, own binary name
bash research/f3_parity/baseline.sh verify    # golden rows against the manifest, then 16 runs against the hashes (~1.5 min)
```

- `verify` fails on the first different run set and prints recorded and new hashes.
- A wanted change of the paper venue, the router, the engine or `config/config.yaml` changes the hashes. Then `record` them
  again in the same commit and say why; line 2 of the file names the commit and the config hash they belong to.
- L1 parity of the strategy runtime (Phase F3) means: ReplayHost with the `mm` plugin gives these 16 hashes.
