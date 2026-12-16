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
workspace Cargo.lock next to it. Env: `LATS`, `TAG`, `INSTANCE_SUFFIX` (other instance yaml), `MM_REPO`, `LAT02_DATA`.
After a host restart check the files: `gzip -t work/*.rows.gz` (a reboot zeroed two of them and one run once).
