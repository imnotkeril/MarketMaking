#!/usr/bin/env bash
# SIM-01 part 2: the live paper instances mm-eth / mm-btc (strategy-host, PaperExecution on the live feed) against
# `replay` of the same hours from the recording (md_*, schema public). Paper / recorded data only; the database is read
# READ ONLY (psql default_transaction_read_only=on inside the timescaledb container); no container is touched.
#   sim_01/live.sh export     live fills + orders of the windows -> out/live/<win>_<pair>.{fills,orders}.csv
#   sim_01/live.sh run [P]    replay of every window with config/strategies/mm-<pair>.yaml (warmup 15 min)
# Windows (both sides running, recording complete, no restart inside): W1 2026-12-21 04:10 .. 06:30Z, W2 2026-12-22 03:00 .. 04:55Z.
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-build-2}"
bin=replay_sim01
image=f332-rust:1.96
rel="research/sim_01/out/live"
WINDOWS="w1 2026-12-21T04:10:00Z 2026-12-21T06:30:00Z
w2 2026-12-22T03:00:00Z 2026-12-22T04:55:00Z"
q() { docker exec -i marketmaking-timescaledb-1 sh -c 'PGOPTIONS="-c default_transaction_read_only=on" psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -Atq' ; }

case "${1:-}" in
  export)
    mkdir -p out/live
    # With the archive of OPS-03 (scripts/ops/history) finished orders older than 2 days are not in tm_orders any more.
    all_orders="$(echo "select case when to_regclass('tm_orders_all') is null then 'tm_orders' else 'tm_orders_all' end" | q)"
    while read -r w from to; do for p in eth btc; do
      echo "\\copy (select ts, client_id, instrument, side, price, qty, role, fee from tm_fills where account = 'st:mm-$p' and ts >= '$from' and ts < '$to' order by ts, id) to stdout csv header" | q >"out/live/${w}_$p.fills.csv"
      echo "\\copy (select substr(instrument, 1, strpos(instrument, ':') - 1) as venue, count(*) from $all_orders where account = 'st:mm-$p' and created_at >= '$from' and created_at < '$to' group by 1 order by 1) to stdout csv header" | q >"out/live/${w}_$p.orders.csv"
      bash export.sh "live$w" "$(date -u -d "$from - 15 minutes" +%FT%TZ)" "$(date -u -d "$to + 1 minute" +%FT%TZ)" public "${p^^}"
    done; done <<<"$WINDOWS"
    wc -l out/live/*.csv
    ;;
  run)
    while read -r w from to; do for p in eth btc; do
      dir="$rel/${w}_$p"  # replay subtracts the warm-up itself: --from is the first traded instant
      [ -f "$root/$dir/done" ] && continue
      mkdir -p "$root/$dir"
      MSYS_NO_PATHCONV=1 docker run --rm -v "$root:/src" -v "$vol:/src/target" -w /src --cpus 1 --memory 3g --network marketmaking_default \
        -v "$repo/.env:/run/mm.env:ro" -e BIN="$bin" "$image" bash -c '
        set -a; . /run/mm.env; set +a
        unset RUST_LOG
        db="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
        set -e
        "./target/release/$BIN" --db-url "$db" --instance "$1" --source md --md-schema public --from "$2" --to "$3" \
          --warmup-mins 15 --out "$4" >/dev/null
        rm -f "$4/decisions.log"
      ' x "config/strategies/mm-$p.yaml" "$from" "$to" "$dir" 2>"$root/$dir/stderr.txt" && touch "$root/$dir/done" \
        || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
    done; done <<<"$WINDOWS"
    ;;
  *) sed -n '2,7p' "$0"; exit 1 ;;
esac
