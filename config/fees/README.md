# Fee schedules (BLUEPRINT ADR-P4)

One file per venue product line; loaded by `bot_core::platform::fees::load_dir`. Rates in bps of notional, quoted as
strings so they stay exact Decimals; negative maker = rebate. Every file needs a `retail` tier. `what_if: true` marks
tiers we cannot reach in paper (MM programs). Numbers and sources: docs/platform/FEES.md. Re-check `checked` dates
before using a schedule in a result.

The port of the `bot` (strategy `mm`) pays what `paper.fees` in `config/config.yaml` charges: `binance_spot: retail_bnb`
(7.5 / 7.5), `coinbase_spot: retail` (EU / UK, 25 / 50), `kraken_spot: retail` (40 / 80).
