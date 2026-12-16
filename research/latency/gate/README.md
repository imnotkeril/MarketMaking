# LAT-05 latency gate

Replays the LAT-02 Binance spot recording through the F3-04 `HistoryHost` with the `mm` plug-in at several total
latencies. Result: REPORT.md. Paper only, public data only, no database.

```
bash prep_all.sh 3      # work/<sym>_<block>.rows.gz / .l1.npz / .meta.json from research/latency/record/data
bash run.sh build       # replay/ -> lat05_replay in Docker f332-rust:1.96, --offline, volume mm-lat05
bash run.sh catalog     # tick / lot of BTCUSDT, ETHUSDT (Binance public REST, once)
bash run.sh 4           # out/main/<pair>_<block>/L<ms>/ ; skips finished runs (done marker)
python analyze.py && python report.py > out/main/tables.md
```

Rows format (`*.rows.gz`, one per line, exchange time in us, sorted):
`B,<at>,<px;sz|...bids>,<px;sz|...asks>` and `T,<at>,<T>,<price>,<qty>,<S|B aggressor>,<trade id>`.
`replay/` is its own cargo package (empty `[workspace]`, path dependency on bot_core); `run.sh build` copies the
workspace Cargo.lock next to it. Env: `LATS`, `TAG`, `INSTANCE` (yaml prefix, default `mm`), `INSTANCE_SUFFIX`, `VOL`
(docker target volume, default `mm-lat05`), `MM_REPO`, `LAT02_DATA`.
After a host restart check the files: `gzip -t work/*.rows.gz` (a reboot zeroed two of them and one run once).

## LAT-05b: the same map on `mm_pro` (REPORT-mm_pro.md)

`mmpro-<size>-<pair>.yaml`: BIG-04 chosen set (toxic pull + queue keep), F3-31 fast-path flags, quotes at the touch
(`base_spread_bps 0`, `requote_threshold_bps 0`), order budget 23 / 10 s. `1k` = $10k deposit, ~$700-1000 quotes;
`5k` = $100k deposit, ~$3500-5000 quotes, limits x10.

```
VOL=mm-lat05b bash run.sh build
for s in 1k 5k; do VOL=mm-lat05b INSTANCE=mmpro-$s TAG=mmpro-$s bash run.sh 4; done
for s in 1k 5k; do python analyze.py --tag mmpro-$s && python report.py mmpro-$s > out/mmpro-$s/tables.md; done
```
The `mm` run above is unchanged (defaults: `INSTANCE=mm`, `VOL=mm-lat05`, `TAG=main`).
