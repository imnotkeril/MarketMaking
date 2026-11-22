# ROLLOUT - stage ledger (trading-live G6)

Single source of truth for which stage the bot is in. **Current stage: 1 (paper). No live stage has been entered or requested.** The project is "paper-ready", not live-ready. Agents never enter a live stage: every row below the paper stage needs the user's explicit yes in chat, quoted in the ledger line.

Last updated: 2026-11-23 (H-P1, release-prep). Evidence: `docs/QA.md` (QA, drills, soak), `docs/REVIEW.md` (gate table, round 2), `docs/RELEASE.md` (release-prep checklist), `docs/RUNBOOK.md` (operations).

## Rules (from the router, G6)
- Order: Stage 0 backtest -> Stage 1 paper >= 14 days -> Stage 2 live, minimal size, supervised -> Stage 3 gradual increase, one limit change at a time.
- Every stage entry and every limit change needs the user's explicit yes, quoted below with date.
- Any gate failure or unexplained discrepancy rolls back one stage (kill, then revert to the previous stage's limits).
- Paper results are not proof: paper fills have no queue position (optimistic). Live results must be explained against a backtest/parity report, not "better than expected".
- Default config cannot trade live: `execution.mode: "paper"`; live needs the `live` Cargo feature, `execution.mode: live`, exchange keys in the environment, and the user's decision. Do not add keys or flip the mode without the user's yes.

## Ledger

| Stage | Name | Status | Entered | Limits | Result / evidence | User YES (quote) |
|---|---|---|---|---|---|---|
| 0 | Backtest | NOT DONE. No backtest exists; there is no G0 strategy evidence in `docs/SPEC.md` (net of costs, out-of-sample, deflated Sharpe, capacity). | - | - | - | - |
| 1 | Paper (live market data, simulated fills) | **CURRENT** (running on the local Docker stack, ETH/USDT :8080, BTC/USDT :8081) | 2026-11-22 (first fills after H-B7b; BTC day under pre-H-B11 limits archived, see `docs/ops/`) | `config/config.yaml`: `risk.capital_usd` 10000, `daily_loss_pct` 0.03, `max_drawdown_pct` 0.20, `all_venues_down_kill_secs` 30, price collar 50 bps; quote size fractions of capital (H-B11) | QA 2026-11-22: 370 tests pass (377 at release-prep), drills (kill / restart halted / clear-kill / BTC restart restore) passed, 16m52s soak with 0 spurious kills (`docs/QA.md` sections 5-6). **14-day duration NOT reached**: the clock has not been declared started by the user; candidate start is the first day on the current build (2026-11-23), earliest 14-day end 2026-12-07, restarted by any strategy or limit change. | Paper only, no live yes needed. Limits table signed by the user: NOT recorded (H-B11 values are the agent's proposal) |
| 2 | Live, minimal size, supervised | **NOT STARTED** | - | to be set by the user (trivial amount, tight limits) | - | none |
| 3 | Live, gradual increase | **NOT STARTED** | - | one limit change at a time, each by the user's yes | - | none |

## What Stage 2 needs (all open; none may be claimed from paper evidence)

| Gate | Needed before Stage 2 | State (2026-11-23) |
|---|---|---|
| G0 Strategy evidence | `quant` verdict: net of costs, OOS + hold-out, deflated Sharpe, capacity vs intended size; user yes to proceed | OPEN, no backtest (REVIEW G0 N/A) |
| G4 Unknown outcomes | `PENDING_UNKNOWN` order state, resolve via status query/reconciliation before any new order; fault-injection for timeout-after-accept / timeout-after-reject | OPEN, paper client cannot time out; live clients never run against a venue (QA section 1, last row) |
| G6 Staged rollout | >= 14 days paper with live data, results compared to backtest expectations; this ledger kept; user yes per stage | OPEN, 14 days not reached, no backtest to compare with |
| G7 Exchange constraints | Rate limits from response headers, 429/418/403 handling, reconnect backoff with jitter, no connect storms; tests with mocked 429/418/403 | OPEN, no REST in paper; live clients unit-tested only |
| G11 Backtest-live parity | Same strategy code in backtest, paper, live; measured fill-rate/latency/slippage differences fed back | OPEN, no backtest; R-09 (stale-venue rejects, 0.8% in soak) is also open (P2, `docs/QA.md` section 12) |
| 14-day soak | Paper soak of 14 days covering several regimes/sessions, with a parity report | OPEN, longest run so far 16m52s (QA soak) |

Also required before Stage 2 and not yet in place (from `docs/RELEASE.md` gaps): outbound alert channel (Telegram/email) tested end to end (G10), key permissions set up by the user (trade-only, no withdrawal, IP allowlist, separate testnet/live keys), gitleaks in pre-commit and CI (G9; one-off scan is clean), host hardening (non-root containers, firewall, NTP, log/disk limits), rotation of the dev PIN/password and removal of `MM_DEV_INSECURE` (REVIEW R-37), and the user's signed limits table.

## Entry template (copy one line per stage change)
`YYYY-MM-DD | stage N -> M | limits: <table or diff> | reason | result after N days | user YES: "<verbatim quote>"`

## History
- 2026-11-23 | ledger created at release-prep (H-P1); stage 1 paper is current, no live stage entered or requested | version 0.2.0 prepared locally, not pushed.
