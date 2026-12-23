# Public open-interest history for USDT perpetuals (AL-10)

Checked on 2026-12-23 / 24 (UTC). No key, no paid or registered source, no Deribit. Nothing was backfilled or stored.

## Sources

| source | first date (BTC) | step | unit | limit | terms | repeat with |
|---|---|---|---|---|---|---|
| **Binance Vision archive** `data/futures/um/daily/metrics` | **2020-09-01** (ETH 2021-12-01; else from listing) | 5 min, one file per coin and day | coins (`sum_open_interest`), USDT (`..._value`) | none posted for files | allowed for personal trading | `oi_probe.py archive BTCUSDT` |
| **OKX** `rubik/stat/contracts/open-interest-history` | 2024-02-04 at 1D | 1D since 2024-02; 1H last 60 days; 5m last 5 days | contracts, coins, USD | 100 rows a request, 10 requests / 2 s; 1,440 newest entries per period | allowed for personal trading | `oi_probe.py okx BTC-USDT-SWAP --deep` |
| Binance REST `openInterestHist` | last 1 month only (API docs) | 5 min .. 1 d | coins, USDT | 500 rows, 1,000 requests / 5 min | **not clear, not probed** | - |
| Bybit `v5/market/open-interest` | not probed | - | - | - | **terms not read, owner's decision** | - |
| Gate `futures/usdt/contract_stats` | not stated in the docs, not probed | not stated | contracts, USDT | public endpoints 200 requests / 10 s | **not clear, not probed** | - |

Commands run as `python research/lab/data/oi_probe.py ...` with the lab venv. The Binance REST row comes from a summary of
the documentation page and was not checked word for word. Bitget was not looked at.

## Terms (short phrases; read on 2026-12-24)

- **Binance Vision**: [Dataset Terms](https://data.binance.vision/Binance_Vision-Terms_of_Use.pdf) v1.1 of 2026-12-21,
  licence CC BY-NC-SA 4.0 plus §4.2 "for personal trading on your own account". §7.1: follow "posted rate limits, automated
  script guidelines". No redistribution of the data (§4.4), so no real rows in tests or in a published repository.
  §4.6 lets a computing or AI provider touch the data only "solely as your processor": no retention, no model training.
- **OKX**: [API Agreement](https://www.okx.com/en-gb/help/okx-api-agreement) of 2026-07-28 (the en-gb copy; other regions
  may differ). §9.4: "personal, non-commercial trading"; no passing the data to third parties; automated reading must not
  exceed what that use needs.
- **Binance REST**: the [Terms of Use](https://www.binance.com/en/terms) §14.1.2 name "Binance APIs, subject to separate API
  terms". Those API terms were not found or read, so REST was not probed. The archive gives the same series and far more of it.
  (Our recorders already poll the live `openInterest` endpoint; that is outside this task.)
- **Bybit**: **terms not read, owner's decision.** The help centre (2026-10-20) says the latest version is at
  [this page](https://www.bybit.com/legal/service-specific-terms/API-Terms); opening it needed the owner's approval in the
  browser, nobody could answer, and it was not tried another way. No probe request was sent to Bybit. (An
  [API terms PDF](https://www.bybit.com/common-static/compliance/legal/BYBIT/df1923006718fbba8ba70d7d762b9866.pdf) found by
  search before that forbids resale, §6.7, and to "commercially exploit" the API, §6.9; it may be an old version.)
- **Gate**: [User Agreement](https://www.gate.com/user-agreement) of 2026-07-22. §16.2 licenses use "for non-commercial or
  personal use", §2.11 lists "unauthorized API use, data scraping" as prohibited, with no line that public endpoints are
  exempt. Unclear.

## What the probe saw

Symbols: BTCUSDT, ETHUSDT and three S01 coins listed later (HYPE, TAO, ENA).

| coin | archive: first .. last day, days without a file | OKX 1D: first day, days missing |
|---|---|---|
| BTC | 2020-09-01 .. 2026-12-22, 0 | 2024-02-04, 0 |
| ETH | 2021-12-01 .. 2026-12-22, 0 | 2024-02-04, 0 |
| HYPE | 2025-05-30 .. 2026-12-22, 0 | 2025-02-22, 0 |
| TAO | 2024-04-11 .. 2026-12-22, 0 | 2024-09-21, 0 |
| ENA | 2024-04-02 .. 2026-12-22, 0 | 2025-09-18, 0 |

- Sample days (first full day, 2025-06-15, 2026-12-20): 288 of 288 five-minute marks, no zero or empty value.
- **Traps**: rows in a file are **not sorted** (sort by `create_time`); BTC 2020-09-02 holds every row twice.
- **Revisions**: the files are rewritten. Most were last written more than 7 days after their day (BTC: written 2023-06-16
  .. 2026-12-23; HYPE, TAO, ENA: all since 2026-11). Whether any value changed cannot be told from one reading. A backfill
  should keep each file's checksum and compare later. Revisions on OKX: not checked.
- **Against our `pf_oi`** (read-only, 2026-12-20, `oi_probe.py compare BTCUSDT ETHUSDT --day 2026-12-20`): `create_time` is the
  moment of the value (a shift of 5 minutes either way fits much worse). `|archive / pf_oi - 1|`:

| coin | marks matched of 288 | median | 95th | max |
|---|---|---|---|---|
| BTC | 236 | 0.4 bps | 1.6 | 10.8 |
| ETH | 236 | 0.3 bps | 1.7 | 10.9 |

  The unmatched marks have no `pf_oi` row within 60 s before them. `pf_oi` had no rows for HYPE, TAO, ENA on that day.

## Recommendation

Use the **Binance Vision archive**: longest, five-minute, matches what we record, terms allow personal trading.

- Rows for S01's 49 coins since 2024-01-01: at most 49 x 1,087 days x 288 = 15.3 M at 5 min (later listings and MKR make it
  less), about 1.3 M if only hourly values are kept.
- Download: up to 53,000 files, about 11-13 MB zipped per full coin, so about 0.6 GB; at one request a second about 15 hours
  (checksums double the requests). Database size is a guess: 1-1.5 GB at 5 min before compression, a tenth of that hourly.
- A backfill would need: a table (venue, symbol, ts, coins, USDT, file checksum) by a new migration; a resumable lab command
  that sorts and de-duplicates rows and records days without a file; a check of MKRUSDT and other delisted coins (not probed
  here); a decision on 5 min against 1 h.
- OKX is a cross-check only: daily values since 2024-02.
