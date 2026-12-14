# F3 parity report

## L3 closed loop (F3-17)

### Rules, fixed before the first control run (2026-12-14)

Written when 5 of the 48 paired runs had been seen and before any code of the control existed. Not changed afterwards.

**Compared:** old `backtest` against `replay` with the `mm` plug-in, commit 151dd3c, 8 windows x 3 warmups (15 / 30 / 45 min) x ETH
and BTC, honest paper profile, recorded regimes, loss limits out of reach on both sides. `replay` starts at `from - warmup` with
warmup 0, because it mutes orders in its own warmup while `backtest` trades through it.

**Tolerances** (docs/plan.md, F3 parity table): orders +-5 %, fills and notional +-10 %, venue share +-5 pp, edge +-0.3 bps, 5 s
markout +-0.5 bps. Net bps is shown with its standard error and not gated. Value compared: the mean over the 24 runs of a pair.
Choices the table leaves open: venue share is the share of the notional; edge and markout are weighted by notional.

**Window:** fills, notional, shares, edge, markout and net are measured in `[from, to)` by arrival time, without the warmup, on every
side. Orders are those that came to rest, warmup included on every side, because `backtest` has no other count. Notional stands
beside the fill count: the platform fills an order in parts, so the count alone says little.

**Controls** (`backtest --control`):
- `shadow` is the control of the gate. The old run is unchanged; its order commands also go to `PaperExecution`, whose fills are
  recorded and not fed back. Known limit: the old engine does not see the shadow fills, so its commands follow the inventory of
  the old fills, not that of the shadow.
- `closed` is information only. The old engine, router and risk manager trade against `PaperExecution`. It never excuses a miss.
- Latency, fees and engine settings of both are those of `replay`; both are printed side by side below.

**A miss counts as explained** only if `replay` against `shadow` is inside the same tolerance for that metric and pair, with
`shadow` in the place of the old side. Anything else is a miss of the port. `agg.py --gate` applies exactly this rule.
