# Fee schedules (BLUEPRINT ADR-P4)

One file per venue product line; loaded by `bot_core::platform::fees::load_dir`. Rates in bps of notional, quoted as
strings so they stay exact Decimals; negative maker = rebate. Every file needs a `retail` tier. `what_if: true` marks
tiers we cannot reach in paper (MM programs). Numbers and sources: docs/platform/FEES.md. Re-check `checked` dates
before using a schedule in a result.
