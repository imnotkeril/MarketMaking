#!/usr/bin/env bash
# Export top-5 book levels (read-only) to data/book_<venue>_<sym>.csv. Run from repo root.
set -euo pipefail
for v in binance coinbase kraken; do for s in ETH BTC; do
docker compose exec -T timescaledb psql -U "${POSTGRES_USER:-mm_bot}" -d "${POSTGRES_DB:-mm_bot}" -c "\copy (select extract(epoch from ts) as ts, bid_px[1] bp1,bid_sz[1] bq1,ask_px[1] ap1,ask_sz[1] aq1, bid_px[2] bp2,bid_sz[2] bq2,ask_px[2] ap2,ask_sz[2] aq2, bid_px[3] bp3,bid_sz[3] bq3,ask_px[3] ap3,ask_sz[3] aq3, bid_px[4] bp4,bid_sz[4] bq4,ask_px[4] ap4,ask_sz[4] aq4, bid_px[5] bp5,bid_sz[5] bq5,ask_px[5] ap5,ask_sz[5] aq5 from md_book where venue='$v' and symbol='$s/USDT' order by ts) to stdout csv header" > research/s2_microprice/data/book_${v}_${s}.csv
done; done
