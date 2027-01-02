# research/common

Shared pieces of the research studies (CODE-03). Import from the submodules; the package itself imports nothing.

| module | what | used by |
|---|---|---|
| `metrics` | bps, SE, mean (SE) cell, skew / kurtosis, Sharpe, PSR, expected max SR (SR0), DSR, `norm_cdf` | perps_mm, big_account, quoting_q01, mexc_mm, lead_01 |
| `runs` | replay window dirs: `done` marker, `summary.json` -> net / gross / bps / markout; csv and counters helpers | same |
| `fees` | `config/fees/*.yaml`: `maker_bps(venue, tier, symbol=)`, `taker_bps`, grouped rates (Bybit group1), `Tier` / `Schedule` | perps_mm and big_account verdict tiers |
| `loaders` | read-only `fetch_book` / `fetch_trades` / `fetch_prices` for `md_*`, `mdx_*`, `pf_*` with venue, symbol and `[t0, t1)` filters; pure query builders | alpha_01, lead_01 |
| `report` | `md_head` / `md_row` / `md_table`, `write_lines`, `write_json` (LF) | all migrated aggregation scripts |
| `mmdb` | DB connection from `.env` and `research_results` publishing (psycopg2) | s4_* publishers |

## Fill model of new studies

Since 2026-12-23 a new study on `replay` or `backtest` instances sets `paper_cross_fill: true` in its instance files (SIM-01, section 5;
the lab does it by itself for `kind: plugin`). The engine default stays off, so older configs, their hashes and the paper bots do not
change. A study that has to match an older one leaves it off and says so in its report. Numbers with and without it do not mix
in one table: it moved gross by +0.1 to +0.16 bps in SIM-01.

## Tests (no database)

    PYTHONPATH=research python -m pytest research/common/tests -q

* `test_common_*` unit tests: metrics against scipy, fee lookups in the real `config/fees`, loaders with fake connections, report layout.
* `test_study_loaders.py`: `alpha_01.data.fetch` / `load_fills` and `lead_01.data.load` answer as before the move.
* `test_study_regression.py`: the aggregation scripts run on the synthetic trees of `tests/fixtures/studies/` (made by
  `fixtures/gen_fixtures.py`) and must reproduce `tests/fixtures/golden/` byte for byte (markdown, stdout) or to 1e-9 (json).
  The goldens were captured from the scripts as they were before they used `common` (commit `1621943`).

## Migrated studies

perps_mm (`verdict.py`), big_account (`verdict.py`, `impact/capacity_agg.py`, `mm_pro/agg.py`), quoting_q01 (`agg.py`), mexc_mm (`agg.py`),
lead_01 (`data.py`, `agg3.py`, `hours.py`), alpha_01 (`data.py`). The older `s2_*` ... `s6_*` studies and the one-off scripts
(`big_account/check.py`, `lead_01/leadlag.py`, `alpha_01/{features,walkforward}.py`) were left alone.
