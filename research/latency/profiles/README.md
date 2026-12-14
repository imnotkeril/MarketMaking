# Paper latency profiles (LAT-04)

`config/config.yaml` describes a host in the EU. `japan.yaml` holds the same nine `paper.latency` values measured from the
owner's PC in Japan. The committed EU values stay: changing them would change the parity hashes of `research/f3_parity`.

One way, ms:

| venue | order / cancel | market data | sum = `eu` | sum = `japan` |
|---|---:|---:|---:|---:|
| Binance | 4 | 4 | 160 | 8 |
| Coinbase | 92 | 106 | 100 | 198 |
| Kraken | 121 | 121 | 120 | 242 |

The sum is what the paper venue waits: from the event the bot reacted to until the order works at the venue.

## Use

```
PROFILE=japan bash research/latency/profiles/run.sh base "" eth 2026-11-23T13:30:00Z 2026-11-23T19:30:00Z 30 d23b
PROFILE=eu    bash research/latency/profiles/run.sh base "" eth 2026-11-23T13:30:00Z 2026-11-23T19:30:00Z 30 d23b
```

- Arguments and output layout are those of `research/s3_backtest/e02_e03_job.sh`, so the same job lines (`a|b|..`) work.
  Outputs: `out/<profile>/<cfg>/<pair>_<label>_w<warmup>/`, git-ignored. `summary.txt` prints the latencies used.
- The profile travels by `--config` (a full config file, written to `out/config_<profile>.yaml` on every run). The bot itself
  reads `CONFIG_PATH`, so the same file works there.
- `MM_PAPER_ORDER_LATENCY_MS` and `MM_PAPER_MD_LATENCY_MS` still win over the profile, but they set all venues to one value.
  `MM_PAPER_PROFILE=optimistic` has its own latencies; `run.sh` refuses it.

## Check run (window d23b, base config, warmup 30 min, binary of cfdeeba)

| pair | profile | fills | net bps | Binance net bps | Binance edge bps |
|---|---|---:|---:|---:|---:|
| ETH | eu | 3818 | -14.49 | -10.17 | 1.91 |
| ETH | japan | 3822 | -14.50 | -10.32 | 1.75 |
| BTC | eu | 2649 | -15.22 | -9.46 | 2.38 |
| BTC | japan | 2481 | -15.80 | -9.59 | 2.11 |

`eu` gives the two d23b hashes of `baseline_hashes.txt`, so the runner changes nothing but the latencies. This is one window and one
run (fills include the warmup): it shows that the profile works, not what speed is worth. `md_book` holds a book every 250 ms, so a Binance leg of 8 ms is below
what this data can resolve; LAT-05 needs the LAT-02 recording for that.

`baseline.sh verify` in a worktree needs the main checkout's compose project and `.env`:
`COMPOSE_PROJECT_NAME=marketmaking COMPOSE_ENV_FILES=<main checkout>/.env bash research/f3_parity/baseline.sh verify 3`.

## Measurement

`python measure.py` (10 min, writes `measured.json`): public endpoints only, 2026-12-12 21:59:38Z to about 22:10Z. One process per
venue. No reconnects.

**One way**: age of a feed message on arrival = receive time, corrected by NTP, minus the exchange's timestamp.

| stream | n | min | p50 | p90 | p99 | stdev |
|---|---:|---:|---:|---:|---:|---:|
| Binance `depth@100ms` | 10,822 | 2.3 | **3.7** | 5.5 | 26.4 | 6.4 |
| Binance `trade` | 14,881 | 3.3 | 5.8 | 10.2 | 31.2 | 9.8 |
| Coinbase `level2` | 17,033 | 89.5 | **106.5** | 136.2 | 154.2 | 16.7 |
| Coinbase `market_trades` | 4,886 | 93.1 | 150.6 | 190.8 | 230.4 | 35.0 |
| Kraken `book` | 127,402 | 113.6 | **121.4** | 145.5 | 414.8 | 46.0 |
| Kraken `trade` | 826 | 116.4 | 124.9 | 153.3 | 343.4 | 51.0 |

**Round trip**: request to answer on an open connection, monotonic clock. Half of the bold value is the order / cancel leg.

| request | n | min | p50 | p90 | p99 | stdev |
|---|---:|---:|---:|---:|---:|---:|
| Binance WebSocket API `ping` | 600 | 3.6 | 4.3 | 6.9 | 47.9 | 17.4 |
| Binance REST `time` | 150 | 7.1 | **8.5** | 11.0 | 47.6 | 8.3 |
| Coinbase WebSocket protocol ping | 600 | 173.8 | 174.7 | 178.7 | 207.6 | 10.7 |
| Coinbase REST `time` | 150 | 173.1 | **184.8** | 205.5 | 566.0 | 77.8 |
| Kraken WebSocket `ping` | 600 | 224.1 | 228.4 | 237.2 | 285.4 | 15.8 |
| Kraken REST `time` | 150 | 230.1 | **241.2** | 251.5 | 341.9 | 14.7 |

## Limits

- No request here reaches a matching engine. Real order-to-ack time needs a key (LAT-06) and will be longer.
- The order leg assumes a symmetric path. Through the Binance WebSocket API (LAT-06) it would be about 2 ms instead of 4.
- The PC was at 96-100 % CPU (other sessions compiling), so p90 and above describe the PC as much as the network. The profile
  uses p50 only; the paper venue has no jitter.
- **The Windows clock drifts by about 1.1 ms a minute**: 10 ms behind at 21:44Z, 35 ms behind at 22:10Z, last sync 21:35Z. The
  probe samples NTP every 20 s and interpolates; NTP and Binance `serverTime` agreed within 1 ms. Any one-way number taken with
  the bare PC clock is wrong by more than the whole Binance leg.
- Coinbase moves between runs: `level2` p50 was 115 ms in a 1 min run at 21:44Z, WebSocket ping 162 ms. Take +-10 ms.
- The age starts at the exchange's timestamp. The wait for the next 100 ms Binance batch is not in it, but it is in the recorded
  books.
- The recordings were made on this PC, so their timestamps already are arrival times in Japan. The paper venue needs the market
  data leg anyway: its matcher sees the same delayed data as the bot.
