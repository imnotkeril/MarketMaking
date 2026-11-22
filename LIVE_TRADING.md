> **HISTORICAL / NOT CURRENT (superseded 2026-11-23).** Written before the review and QA
> hardening. The live venue clients described here exist behind the `live` Cargo feature but
> are **not validated for any live stage**: the gates G0, G4 (unknown outcomes), G6 (14-day
> paper stage), G7 (venue rate limits) and G11 (backtest-live parity) are open. The project is
> paper-ready only. Do not follow this document to enable live trading. Current sources:
> `README.md`, `docs/RUNBOOK.md`, `docs/ROLLOUT.md` (stage ledger and what live needs),
> `docs/STATE.md`.

# Live Trading (§7) — build, configure, test

Live exchange execution is implemented in `shared_core::venues::live`
(Binance, Coinbase Advanced Trade, Kraken) behind the **`live` Cargo feature**.
It is **off by default** — the MVP trades on paper. This document is the runbook
for enabling and testing it.

> ⚠️ Live mode places **real orders with real funds**. Test on each venue's
> testnet/sandbox first, with tiny sizes, and watch the dashboard kill switch.

## What's implemented

| Piece | Binance | Coinbase | Kraken |
|-------|---------|----------|--------|
| Signed REST place (post-only) | `LIMIT_MAKER` | `limit_limit_gtc post_only` | `ordertype=limit oflags=post` |
| Cancel / cancel-all / open-orders | ✅ | ✅ (batch) | ✅ |
| Auth scheme | HMAC-SHA256 (hex) | HMAC-SHA256 (hex) | HMAC-SHA512 (base64) + nonce |
| User-data fill stream (WS) | `executionReport` | `user` channel | `executions` channel |
| Rate limit (token bucket, §7.2) | 10/s | 30/s | 1/s |
| Reconnect w/ exp backoff (§7.3) | ✅ | ✅ | ✅ |

Market data (orderbook + tape) still comes from `MarketDataManager`'s public WS
feeds — the live clients re-subscribe to those exactly like the paper client and
add only the private surface (signed order entry + fills).

## 1. Build with the live feature

```bash
cargo build -p bot_core --features live          # or --features "live ml"
```

## 2. Provide API credentials (env / .env)

A venue is enabled only if **both** its key and secret are present; a venue with
no credentials is disabled and the router routes around it. See `.env.example`:

```
BINANCE_API_KEY=...      BINANCE_API_SECRET=...
COINBASE_API_KEY=...     COINBASE_API_SECRET=...   COINBASE_API_PASSPHRASE=...
KRAKEN_API_KEY=...       KRAKEN_API_SECRET=...      # secret is the base64 private key
```

## 3. Switch execution mode

```yaml
# config/config.yaml
execution:
  mode: "live"   # default "paper"
```

If `mode: live` but the binary was built **without** `--features live`, the bot
raises a CRITICAL alert and stays on paper (never trades live by accident).

## 4. Run

```bash
cargo run -p bot_core --features live
```

Startup logs `execution mode: LIVE` and one `live client enabled` line per venue
with credentials.

## Testnet / sandbox endpoints

The clients ship with **production** base URLs. For first tests, point them at
each venue's sandbox by editing the `REST_BASE` / `WS_*` consts (or wire them to
config — a small follow-up):

- Binance Spot Testnet: `https://testnet.binance.vision`, `wss://stream.testnet.binance.vision/ws`
- Coinbase Advanced Trade sandbox (per current Coinbase docs)
- Kraken: validate with `validate=true` on `AddOrder` (no real order placed)

## Known limitations / verify-before-live

- **Compile-unverified in this environment**: the dev machine's AppLocker policy
  blocks cargo from executing build scripts, so this code has **not** been
  compiled/tested here. Build it once on a machine without that restriction
  (or fix AppLocker — see below) before relying on it.
- **Tick/lot rounding**: orders are sent at the quoted price/size as-is. The
  quoting engine quotes on-grid, but per-venue tick/lot filters are not yet
  enforced client-side — a malformed price will be rejected by the venue.
- **WS fill payloads** for Coinbase (`user`) and Kraken (`executions`) are
  parsed best-effort; validate field names against current venue docs with a
  tiny live fill before trusting P&L.
- **Coinbase CDP (JWT/ES256) keys** are not supported — only legacy HMAC keys.

## Unblocking the build (AppLocker)

`cargo test`/`run` fail with `build-script-build … (never executed)` because
AppLocker blocks unsigned executables compiled into the target dir. Fix options
(admin): run the build from an elevated shell, add an AppLocker EXE allow-rule
for the cargo target build-script path, or temporarily set the AppLocker EXE
rule collection to Audit (`Stop-Service AppIDSvc` disables enforcement for the
session). After that: `cargo test --features live` runs the unit tests in
`venues/live/*` (rate limiter, signing vectors, fill parsers).
