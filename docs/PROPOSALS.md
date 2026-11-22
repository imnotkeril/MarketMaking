# Proposals - after v0.2.0 (paper-ready)

date: 2026-11-23 · status: for the user to choose · no code in this document

Sources: `docs/review/design-r2.md` (D-xx), `docs/REVIEW.md` + `docs/review/correctness-r2.md` / `security-r2.md` / `verify-r2.md` (R-xx, S-xx), `docs/RELEASE.md` gaps (G-x), `docs/img/*.png` screenshots, SPEC 5.x.

Effort: **S** about half a day, **M** 1-3 days, **L** about a week or more (agent time, including tests and review).
Priority: **P1** do next (blocks a trustworthy 14-day paper run or is a visible defect), **P2** clear value, **P3** nice to have.

## 0. Recommended order (top 10)

| # | Item | Why now | Effort |
|---|---|---|---|
| 1 | F-01 Outbound alerts (Telegram) | An unattended halt is silent today (G-4); the 14-day paper clock needs it | M |
| 2 | F-02 Paper fill realism (queue position, latency) | Paper P&L is optimistic; without it the 14-day result proves little (G11) | L |
| 3 | B-01 Order-path hardening pack (R-09/H-B23, R-24, R-25, R-26, R-29) | Remaining G1/G5 gaps, all before live anyway | M |
| 4 | U-01 Empty and warm-up states (D-03, D-04) | Charts show fake zeros ("WIN RATE 0.0%", "SHARPE 0.00") | S |
| 5 | U-02 Mobile / tablet Live layout (D-07, D-11) | Live page usable only at >= 1440 px; owner checks a bot from a phone | M |
| 6 | O-01 + O-05 Pin toolchain/images, CI green, `cargo update` for 21 RustSec advisories | Reproducibility; known vulnerable TLS/QUIC crates | S |
| 7 | S-A Security pack (S-03 login rate limit, S-04 weak-secret refusal, S-09 WS token) + rotate dev creds (G-7) | Required before any non-loopback exposure | M |
| 8 | F-03 Daily session report | One-screen answer to "how did the bot do yesterday" | M |
| 9 | O-02 Next.js upgrade 14 -> 15 (G-1, S-08) | 5 npm advisories incl. 1 critical | M |
| 10 | F-04 Parameter sweep on recorded data | Tune spread/skew with evidence instead of by feel (G0) | L |

## 1. Design improvements (dashboard)

| id | P | What | Source | Effort |
|---|---|---|---|---|
| U-01 | P1 | Empty and warm-up states everywhere: "collecting 47 s" on Print Chart/heatmap after a restart (or backfill from DB), "needs >= 20 fills" instead of 0.00 Sharpe / 0.0 % win rate, "-" below minimum sample | D-03, D-04 | S |
| U-02 | P1 | Responsive Live page: one-column stack < 768 px, compact legend, full-width heatmap, YAML card with horizontal scroll; a "phone glance" view (status, Net PnL, position %, PAUSE/KILL) | D-07, D-11 | M |
| U-03 | P2 | One number formatter: thousands separator, qty to lot precision (4 dp ETH / 6 dp BTC), price to tick, fee 4 dp; apply to Audit log and P&L tiles | D-06, D-16 | S |
| U-04 | P2 | Status tiles on the first screen like ref-2: spread, skew, quote age, kill-switch tile, last 5 alerts. Today these live only in the top bar | D-15 | M |
| U-05 | P2 | a11y pack: `aria-current` on nav, visible `:focus-visible` ring, muted text lifted to >= 4.5:1, `prefers-reduced-motion` stops pulses and chart animation | D-13 | S |
| U-06 | P2 | Chart hygiene: TradingView logo outside the plot, smaller "Current: -4.44 ETH" header (no wrap), Replay bubbles capped/log-sized with a legend, Health x-axis HH:mm:ss | D-08, D-09, D-10, D-14 | S |
| U-07 | P3 | Rename the green "LIVE" badge to "WS OK" (it reads as live trading next to PAPER); find the one 404 on first load | D-17, D-12 | S |
| U-08 | P3 | Halted-state design pass: full-width red banner, reason + time + who, Clear-kill path, greyed quoting panels. Not yet reviewed visually | D-15 | S |
| U-09 | P3 | Saved layouts per pair (the widget grid already has EDIT/RESET): named presets "Trading", "Microstructure", "Debug" | screenshot | S |

## 2. Features and functionality

### Trading quality
| id | P | What | Why | Effort |
|---|---|---|---|---|
| F-02 | P1 | Paper fill realism: queue position estimate (volume ahead at our price level must trade first), configurable latency per venue, partial fills by traded size, optional adverse "fill only when price trades through" mode; show "optimistic vs realistic" P&L side by side | Paper fills are optimistic (known trap); the 14-day verdict depends on it | L |
| F-04 | P2 | Parameter sweep / backtest on recorded data: replay stored trades + books through the same quoting engine, grid over half-spread, skew, quote life; output Sharpe, fill rate, adverse selection per setting | G0 strategy evidence before any live stage | L |
| F-05 | P2 | Toxicity signal (VPIN or short-horizon markout) feeding spread widening; dashboard markout chart (P&L of each fill 1 s / 5 s / 30 s later) | Adverse selection is the main loss driver of a MM; markouts measure it directly | M |
| F-06 | P3 | Volatility-adaptive spreads (Avellaneda-Stoikov style reservation price) as an alternative quoting model selectable in config | Benchmark against the current skew model with F-04 | M |
| F-07 | P3 | Cross-venue hedge leg in paper (hedge net delta on the most liquid venue with taker fees) | "HEDGE Δ" is displayed but not acted on | M |

### Operations and safety
| id | P | What | Why | Effort |
|---|---|---|---|---|
| F-01 | P1 | Outbound alerts: Telegram bot (token in env), CRITICAL immediately (kill, halt, all venues down, clock drift), WARN digest every 15 min, `/status` command replying with PnL and position; tested end to end | G-4, router G10 "alert routes tested" | M |
| F-03 | P2 | Daily session report (UTC day): P&L attribution (spread, adverse selection, inventory, fees), fills, uptime, halts, max position; dashboard page + optional Telegram message | Makes the 14-day paper clock reviewable day by day | M |
| F-08 | P2 | Scheduled DB backup (daily pg_dump, keep 7) with a restore drill script | G-5; restore proven once in A-02, not scheduled | S |
| F-09 | P2 | Config change from the dashboard behind the PIN: edit spread/size/limits with validation, diff preview, audit log row, hot reload without restart | Today config is YAML + restart | M |
| F-10 | P3 | Multi-pair overview page: all running bots on one screen (status, PnL, position %, last alert), one-click to a pair | Two bots run now (ETH, BTC), more planned | S |
| F-11 | P3 | Grafana dashboards shipped with compose (Prometheus already runs): latency, reject rate, quote age, WS reconnects | Observability without opening the app | S |

### Backend debt worth bundling (from reviews)
| id | P | What | Source | Effort |
|---|---|---|---|---|
| B-01 | P1 | Order-path pack: router ack/reject to engine (H-B23/R-09), router does not drain a dead engine's queue (R-24), price on the venue's own touch (R-25), max order notional / open orders / order rate (R-26), reconciliation compares venue vs tracked exposure and halts on mismatch (R-29) | G1, G5 | M |
| B-02 | P2 | Control endpoints tests (R-27), uncovered guards (R-28), shared persist-retry helper (R-40), deterministic supervisor tests (R-41) | review r2 | S |
| B-03 | P3 | Small fixes: flip-past-limit (R-31), cancel spam while paused (R-32), bounded client-id set (R-33), quiet-book staleness per venue (R-36), Debug redaction of secrets (S-07) | review r2 | S |
| B-04 | before live | UNKNOWN order outcome state (R-30, G4), live venue log redaction (S-06), pyo3 >= 0.24.1 if `ml` is enabled (S-10) | live gates | M |

## 3. Release / ops gaps (from RELEASE.md)
| id | P | What | Source | Effort |
|---|---|---|---|---|
| O-01 | P1 | Pin `rust-toolchain.toml` to 1.96, pin image digests; fix 2 clippy lints of 1.100 so the floating tag also passes; make ci.yml pass on first push (needs a Postgres service for DB tests) | G-3 | S |
| O-02 | P2 | Next.js 15 upgrade + `npm audit` clean | G-1, S-08 | M |
| O-03 | P2 | Non-root containers, compose log/disk limits, gitleaks pre-commit + CI job | G-6 | S |
| O-05 | P1 | `cargo update` pass for 21 RustSec advisories (quinn-proto x7 incl. 2 high, rustls x4, url, webpki-roots, ...), `cargo tree -i` for pyo3/rsa/rkyv/libsqlite3-sys, then re-test; add `cargo audit` to CI | G-2, A-01 | S |
| O-04 | user | Rotate PIN/password, drop `MM_DEV_INSECURE` (RUNBOOK section 7) | G-7, R-37 | user, 5 min |

## 4. Not proposed (on purpose)
- Live trading, exchange keys, withdrawals: blocked by design until gates G0-G11 and the user's explicit yes.
- ML forecasting (`--features ml`): no evidence yet that it beats the simple signals; revisit after F-04 gives a baseline.
