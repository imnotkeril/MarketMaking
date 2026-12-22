"""Shared building blocks of the research studies (CODE-03).

Import what you need from the submodules; this package imports nothing at load time (no database driver, no numpy).

    common.metrics  bps / SE / Sharpe / PSR / DSR / skew / kurtosis, notional-weighted markout
    common.runs     replay window directories: `done` marker, `summary.json` -> net / gross / bps
    common.fees     fee schedules of `config/fees/*.yaml`: tier lookup by venue, tier, role and symbol
    common.loaders  typed read-only loaders of md_book / md_trades / pf_book / pf_trades / pf_bbo / mdx_book / mdx_trades
    common.report   markdown table and file writers that keep the studies' table layout
    common.mmdb     DB connection from the repo `.env` and `research_results` publishing (needs psycopg2)
"""
