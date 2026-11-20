# MM Bot V2 — Project Status / Handoff

_Last updated: 2026-06-16. Spec: `MM_BOT_V2.md`. Branch: `develop`._

> **Git:** repo has **0 commits** — entire project is uncommitted/untracked. Do NOT commit
> unless the user explicitly asks. Work stays on `develop`.

---

## How to run (one button)

```bash
docker compose up -d        # full stack
# dashboard:  http://localhost:3000   (login required)
```

Running services (ports):
- `dashboard`  → :3000  (Next.js standalone)
- `bot`        → :8080  (ETH/USDT instance, dashboard_api WS+REST)
- `bot-btc`    → :8081  (BTC/USDT instance, `MM_SYMBOL=BTC/USDT`)
- `timescaledb`→ :5432  | `redis` → :6379
- `prometheus` → :9090  | `grafana` → :3001

Multi-pair = one bot instance per pair (own port, shared JWT secret + DB).
Dashboard pair dropdown (TopBar) switches WS/API target. Registry: `dashboard/lib/pairs.ts`.

Rebuild just the dashboard after frontend edits:
```bash
docker compose build dashboard && docker compose up -d --no-deps dashboard
```
(`--no-deps` avoids redis :6379 "port already allocated" when stack is up.)

Local typecheck: `cd dashboard && npx tsc --noEmit`.

---

## DONE

### Backend (Rust workspace: shared_core, bot_core, dashboard_api)
- Core MM engine: market data (Binance/Coinbase/Kraken WS), aggregator, quoting
  (spread/skew), regime classifier (rules + GMM), signals (OFI, trade momentum,
  cumulative delta), risk/inventory, P&L, persistence (TimescaleDB), Redis.
- **Live venue execution** (`live` feature): Binance/Coinbase/Kraken clients —
  HMAC signing, token-bucket rate limiting, user-data WS. All 58 tests pass, clippy clean.
- **Python PyO3 ML bridge** (`ml` feature): GMM regime classifier. `python/` populated.
- `dashboard_api`: msgpack WS (frozen §10.1 contract) + REST control + JWT auth (Argon2).
- Binance feed fix: WS stream names must be **lowercase** (`btcusdt@trade/...`) — was 0 trades.
- `MM_SYMBOL` env override → `config.apply_symbol()` derives per-venue symbol formats.
- `symbol` field added to ApiConfig + HealthDto (drives dashboard labels).

### Dashboard (Next.js 14 App Router, Zustand, msgpack WS)
- Full LIVE page (`/`): 15 panels in react-grid-layout (drag/resize).
- AppShell wires `useAuth` + `useWebSocket(token)`, auth-gates to `/login`.
- Multi-pair switcher; `useBaseAsset()` derives base label from active pair.

### Perf pass (the "лаги/не гладко" fixes) — research-backed (Bookmap/HFT patterns)
- **OrderbookHeatmap**: dirty rendering — repaint only on new column (~10Hz) or resize,
  not every animation frame (was ~2.1M fillRect/s at 60fps). Main jank source.
- **TradeHistogram**: throttle tape sampling 4Hz→1Hz (`hooks/useThrottled.ts`) — recharts cost.
- **Tape**: cap rendered rows to 80; fixed broken pause-on-hover (was `paused ? rows : rows` no-op).

### Panel correctness fixes (per user screenshots)
- Removed hardcoded "ETH" labels → live base asset everywhere (TopBar, CumDelta, Inventory,
  Quotes, Histogram, PrintChart, Tape).
- fillStore seeds 847/460 → 0 (real counters). InventoryRisk static limit bars → live data.
- **Microstructure Signals**: per-signal auto-scaling sparklines (fixed domains hid flat
  series like spread≈0; yellow line was invisible).
- **Cumulative Delta**: adaptive units — `/1000 "k"` zeroed BTC values; now raw when <1000.
- **Trade Histogram → Notional USD** (size×price): BTC base sizes are dust (0.00008) → pointless;
  USD distribution is readable + pair-agnostic. Fixed tiers >$1k/>$10k/>$100k = real large prints.
- **OrderbookHeatmap price axis**: spans full traversed price range across all columns
  (like Print Chart) instead of latest book's ±$0.5; clean 6-tick axis; bright current-mid
  line + price label.
- **PhaseSpace 3D**: removed chaotic connecting-line "web"; faded point cloud by age;
  colored/visible axes + unit cube + origin marker. (2D is the clean default.)

---

## OPEN / NOT DONE

### Known panel issues (lower priority)
- **Print Chart "медленный/ступенчатый"**: lightweight-charts time axis is in **seconds**,
  so mid updates once/sec → stepwise line. Needs sub-second time axis to smooth. Not a bug.
- **Heatmap left-empty at start**: 90s column buffer fills over time; verify backend orderbook
  cadence if it stays sparse. Consider confirming `orderbook` msg rate from `bot`.
- **Tape "Large Only" filter**: LARGE/XLARGE thresholds still 10/50 base units (ETH-calibrated) —
  never trigger for BTC. Make adaptive (USD notional) like the histogram.
- Per-exchange stats show 0ms/0%/100% (no paper fills yet on those venues).
- Kraken BTC needs `XBT` symbol mapping if Kraken pair enabled.

### Stub pages (build shows 156B = empty)
`/analytics`, `/microstructure`, `/pnl`, `/replay`, `/audit`, `/config` are NOT built yet.
`/health` and `/login` are real. Spec defines these as Pages 2–7 — remaining frontend work.

### Visual
- Pass 1 done (teal panel titles, depth shadows, accent bars). User wants color/widget style
  to match reference screen 2 (grid structure can stay flexible). More iteration expected.

### Infra niggles
- docker-compose warns `The "argon2id"/"v"/"m" variable is not set` — the Argon2 hash `$...`
  is still being interpolated in compose env for some service. Cosmetic for dashboard (login
  works via explicitly-passed bot env) but should be `$$`-escaped properly everywhere.

---

## NEXT (suggested order)
1. Verify current perf/panel fixes with user (heatmap scale, histogram USD, phase space).
2. Build remaining stub pages (Analytics → P&L → Microstructure → Replay → Health detail → Audit → Config).
3. Visual polish pass 2 toward reference screen 2.
4. Optional deeper perf: web-worker msgpack decode; replace recharts→canvas for histogram/scatter;
   code-split below-fold panels (LIVE First Load JS ~296kB).

## Key files
- Backend live: `crates/shared_core/src/venues/live/*`
- WS contract: `crates/dashboard_api/src/serializers.rs` (FROZEN §10.1)
- Symbol override: `crates/bot_core/src/config.rs` (`apply_symbol`)
- Dashboard WS/batching: `dashboard/hooks/useWebSocket.ts`, `dashboard/hooks/useThrottled.ts`
- Panels: `dashboard/components/panels/*`
- Pair registry/stores: `dashboard/lib/pairs.ts`, `dashboard/stores/pairStore.ts`, `dashboard/hooks/usePair.ts`
