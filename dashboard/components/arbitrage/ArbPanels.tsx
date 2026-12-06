/**
 * S6-ARB arbitrage page panels (`arb_bot`, paper / public data). Terminal style:
 * `.panel` cards with the salmon title tab. Data from `useArbStore` (fed by
 * `useArbFeed`). Edges in bps of the reference mid; "net" = after both (or 3)
 * retail taker fees and the latency haircut; "zero-fee" = after the haircut only.
 */
"use client";

import { useMemo } from "react";
import { CartesianGrid, Legend, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { EmptyState } from "@/components/ui/EmptyState";
import { Tile } from "@/components/ui/Tile";
import { RC_INIT } from "@/components/charts/chartTheme";
import { bps, edgeColor, pct, useArbStore, type HeatMetric } from "@/lib/arbApi";
import { cn, fmtTime, fmtUsd, pnlColor } from "@/lib/utils";
import type { ArbRoute } from "@/types";

const AXIS_TICK = { fill: "#5d6878", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const TOOLTIP_STYLE = { background: "#0c1118", border: "1px solid #1e2633", fontSize: 11, fontFamily: "var(--font-jetbrains-mono)" };
const TH = "font-normal px-1.5 py-1";
const VENUES = ["binance", "coinbase", "kraken"] as const;
const VENUE_COLOR: Record<string, string> = { binance: "#fbbf24", bybit: "#5aa9ff", okx: "#f0a6ac", coinbase: "#5aa9ff", kraken: "#a78bfa" };
const SHORT: Record<string, string> = { binance: "BIN", coinbase: "CB", kraken: "KRK", bybit: "BYB", okx: "OKX" };

function Panel({ title, right, children, footer }: { title: string; right?: React.ReactNode; children: React.ReactNode; footer?: React.ReactNode }) {
  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">{title}</h3>
        {right && <div className="font-data text-[10px] text-text-muted truncate ml-2">{right}</div>}
      </div>
      <div className="panel-body p-0 overflow-auto">{children}</div>
      {footer && <div className="panel-footer">{footer}</div>}
    </div>
  );
}

function routeLabel(r: { kind: string; key: string }): string {
  return r.kind === "tri" ? r.key.replace("binance ", "BIN ") : r.key.replace(/(binance|coinbase|kraken)/g, (v) => SHORT[v] ?? v);
}

/** KPI strip: cost model, live best edges, would-trade outcomes. */
export function ArbSummary() {
  const state = useArbStore((s) => s.state);
  const connected = useArbStore((s) => s.connected);
  if (!state) return <Panel title="Arbitrage monitor"><EmptyState label="Waiting for arb_bot (:8083)…" /></Panel>;
  const t = state.totals;
  const c = state.config;
  const hours = Math.max(1e-9, (Date.parse(state.timestamp) - Date.parse(state.started_at)) / 3.6e6);
  const fresh = state.books.filter((b) => b.fresh).length;
  const live = state.routes.filter((r) => r.net_bps !== null);
  const bestNet = live.reduce<ArbRoute | null>((a, r) => (a === null || (r.net_bps ?? -1e9) > (a.net_bps ?? -1e9) ? r : a), null);
  const bestZero = live.reduce<ArbRoute | null>((a, r) => (a === null || (r.zero_fee_bps ?? -1e9) > (a.zero_fee_bps ?? -1e9) ? r : a), null);
  const fees = c.taker.map((f) => `${SHORT[f.venue] ?? f.venue} ${f.taker_bps}`).join(" / ");
  return (
    <Panel
      title="Arbitrage monitor"
      right={
        <span>
          run {state.run_id} · {hours.toFixed(1)} h · feed{" "}
          <span className={connected ? "text-buy" : "text-sell"}>{connected ? "live" : "down"}</span> · books {fresh}/{state.books.length} · taker {fees} bps ·
          ${c.size_usd.toLocaleString("en-US")} · {c.latency_ms} ms · haircut {c.haircut_fixed_bps} + {c.haircut_z}σ · PAPER
        </span>
      }
    >
      <div className="grid grid-cols-4 lg:grid-cols-8 gap-1.5 p-2">
        <Tile label="Best net now">
          <span className={cn("font-data text-sm font-semibold", edgeColor(bestNet?.net_bps))}>{bps(bestNet?.net_bps)} bps</span>
          <span className="font-data text-[10px] text-text-muted truncate max-w-full">{bestNet ? routeLabel(bestNet) : "–"}</span>
        </Tile>
        <Tile label="Best zero-fee now">
          <span className={cn("font-data text-sm font-semibold", edgeColor(bestZero?.zero_fee_bps))}>{bps(bestZero?.zero_fee_bps, 2)} bps</span>
          <span className="font-data text-[10px] text-text-muted truncate max-w-full">{bestZero ? routeLabel(bestZero) : "–"}</span>
        </Tile>
        <Tile label="Routes net > 0 now">
          <span className="font-data text-sm text-text-primary">
            {live.filter((r) => (r.net_bps ?? 0) > 0).length}/{state.routes.length}
          </span>
        </Tile>
        <Tile label="Zero-fee > 0 now">
          <span className="font-data text-sm text-text-primary">
            {live.filter((r) => (r.zero_fee_bps ?? 0) > 0).length}/{state.routes.length}
          </span>
        </Tile>
        <Tile label="Would-trades retail">
          <span className="font-data text-sm text-text-primary">
            {t.trades_retail} · {t.wins_retail} won
          </span>
          <span className={cn("font-data text-[10px]", pnlColor(t.pnl_retail_usd))}>{fmtUsd(t.pnl_retail_usd)}</span>
        </Tile>
        <Tile label="Would-trades zero-fee">
          <span className="font-data text-sm text-text-primary">
            {t.trades_zero} · {t.wins_zero} won
          </span>
          <span className={cn("font-data text-[10px]", pnlColor(t.pnl_zero_usd))}>{fmtUsd(t.pnl_zero_usd)}</span>
        </Tile>
        <Tile label={`Latency decay ${c.latency_ms} ms`}>
          <span className="font-data text-sm text-warn">{t.decay_zero_bps === null ? "–" : `${t.decay_zero_bps.toFixed(2)} bps`}</span>
          <span className="font-data text-[10px] text-text-muted">signal − outcome gross</span>
        </Tile>
        <Tile label="Zero-fee win rate">
          <span className="font-data text-sm text-text-primary">{t.trades_zero > 0 ? `${((t.wins_zero / t.trades_zero) * 100).toFixed(0)}%` : "–"}</span>
        </Tile>
      </div>
    </Panel>
  );
}

const METRICS: Array<{ id: HeatMetric; label: string }> = [
  { id: "net", label: "net now" },
  { id: "zero", label: "zero-fee now" },
  { id: "pos", label: "% time net>0" },
  { id: "zero_pos", label: "% time 0-fee>0" },
];

function heatValue(r: ArbRoute | undefined, m: HeatMetric): number | null {
  if (!r) return null;
  if (m === "net") return r.net_bps;
  if (m === "zero") return r.zero_fee_bps;
  if (m === "pos") return r.pos_share_pct;
  return r.zero_pos_share_pct;
}

function heatBg(v: number | null, m: HeatMetric): string {
  if (v === null) return "transparent";
  if (m === "pos" || m === "zero_pos") {
    const a = Math.min(1, v / 30);
    return `rgba(61, 220, 132, ${(0.08 + 0.6 * a).toFixed(2)})`;
  }
  // bps: green for > 0, red for < 0, saturating at 5 bps (zero-fee) or 100 bps (net)
  const scale = m === "net" ? 100 : 5;
  const a = Math.min(1, Math.abs(v) / scale);
  return v > 0 ? `rgba(61, 220, 132, ${(0.15 + 0.6 * a).toFixed(2)})` : `rgba(255, 92, 92, ${(0.08 + 0.55 * a).toFixed(2)})`;
}

/** Venue x venue grid per symbol (rows = buy venue, cols = sell venue). */
export function ArbHeatmap() {
  const state = useArbStore((s) => s.state);
  const metric = useArbStore((s) => s.heatMetric);
  const setMetric = useArbStore((s) => s.setHeatMetric);
  const symbols = useMemo(() => Array.from(new Set((state?.routes ?? []).filter((r) => r.kind === "cross").map((r) => r.symbol))), [state]);
  const routes = state?.routes ?? [];
  const isPct = metric === "pos" || metric === "zero_pos";
  return (
    <Panel
      title="Gap heatmap"
      right={
        <span className="flex gap-1">
          {METRICS.map((m) => (
            <button
              key={m.id}
              type="button"
              onClick={() => setMetric(m.id)}
              className={cn("px-1.5 rounded-sm border", metric === m.id ? "border-accent text-accent" : "border-bg-border text-text-muted hover:text-text-secondary")}
            >
              {m.label}
            </button>
          ))}
        </span>
      }
      footer={<span>row = buy (lift ask), column = sell (hit bid) · bps of mid at ${state?.config.size_usd.toLocaleString("en-US") ?? "–"} · net = gross − both takers − haircut</span>}
    >
      {symbols.length === 0 ? (
        <EmptyState label="No routes yet" />
      ) : (
        <div className="flex flex-wrap gap-3 p-2">
          {symbols.map((sym) => (
            <div key={sym} className="min-w-[210px] flex-1">
              <div className="font-data text-[11px] text-text-secondary mb-1">{sym}</div>
              <table className="w-full font-data text-xs border-collapse">
                <thead>
                  <tr className="text-text-muted">
                    <th className="px-1 py-0.5 text-left font-normal">buy \ sell</th>
                    {VENUES.map((v) => (
                      <th key={v} className="px-1 py-0.5 text-center font-normal">
                        {SHORT[v]}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {VENUES.map((buy) => (
                    <tr key={buy}>
                      <td className="px-1 py-1 text-text-muted">{SHORT[buy]}</td>
                      {VENUES.map((sell) => {
                        if (buy === sell) return <td key={sell} className="px-1 py-1 text-center text-text-muted border border-bg-border/40">·</td>;
                        const r = routes.find((x) => x.kind === "cross" && x.symbol === sym && x.buy === buy && x.sell === sell);
                        const v = heatValue(r, metric);
                        return (
                          <td
                            key={sell}
                            className="px-1 py-1 text-center text-text-primary border border-bg-border/40"
                            style={{ background: heatBg(v, metric) }}
                            title={r ? `${r.key}: gross ${bps(r.gross_bps, 2)}, fees ${r.fees_bps}, haircut ${bps(r.haircut_bps, 2)}` : "not listed"}
                          >
                            {v === null ? "–" : isPct ? `${v.toFixed(2)}%` : bps(v, metric === "net" ? 1 : 2)}
                          </td>
                        );
                      })}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ))}
        </div>
      )}
    </Panel>
  );
}

/** Mini histogram of the zero-fee edge with the route's fee as a marker. */
function MiniHist({ r, edges }: { r: ArbRoute; edges: number[] }) {
  const max = Math.max(1, ...r.hist);
  // bin i covers [edges[i-1], edges[i]); 0-fee > 0 starts at the bin after edge 0
  const zeroBin = edges.findIndex((e) => e === 0) + 1;
  return (
    <span className="inline-flex items-end gap-[1px] h-4" title={`zero-fee edge histogram, bins ${edges.join(", ")} bps`}>
      {r.hist.map((n, i) => (
        <span key={i} className={cn("w-[3px]", i >= zeroBin ? "bg-buy" : "bg-text-muted/60")} style={{ height: `${Math.max(n > 0 ? 8 : 0, (n / max) * 100)}%` }} />
      ))}
    </span>
  );
}

/** Every route: live edge decomposition + since-start statistics. */
export function ArbRoutes({ kind }: { kind: "cross" | "tri" }) {
  const state = useArbStore((s) => s.state);
  const routes = (state?.routes ?? []).filter((r) => r.kind === kind);
  const edges = state?.hist_edges ?? [];
  return (
    <Panel
      title={kind === "cross" ? "Cross-exchange routes" : "Triangular cycles (Binance)"}
      right={kind === "tri" ? `$${state?.config.tri_size_usd.toLocaleString("en-US") ?? "–"} through 3 taker legs` : "since start · $/h = first tick of each episode × executable size"}
    >
      {routes.length === 0 ? (
        <EmptyState label="No routes" />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className={cn(TH, "text-left")}>Route</th>
              {kind === "cross" && <th className={cn(TH, "text-right")} title="bid_sell - ask_buy at L1">Top</th>}
              <th className={cn(TH, "text-right")} title="VWAP at size, before fees">Gross</th>
              <th className={cn(TH, "text-right")}>Fees</th>
              <th className={cn(TH, "text-right")}>Hcut</th>
              <th className={cn(TH, "text-right")}>Net</th>
              <th className={cn(TH, "text-right")}>0-fee</th>
              <th className={cn(TH, "text-right")} title="% of ticks with net > 0 / zero-fee > 0">%&gt;0</th>
              <th className={cn(TH, "text-right")} title="episodes net / zero-fee">Ep</th>
              <th className={cn(TH, "text-right")} title="$/h upper bound net / zero-fee">$/h</th>
              <th className={cn(TH, "text-right")} title="best net / zero-fee since start">Best</th>
              <th className={cn(TH, "text-left")}>0-fee dist</th>
            </tr>
          </thead>
          <tbody>
            {routes.map((r) => (
              <tr key={r.key} className="border-b border-bg-border/40">
                <td className="px-1.5 py-0.5 text-text-primary whitespace-nowrap">{routeLabel(r)}</td>
                {kind === "cross" && <td className={cn("px-1.5 py-0.5 text-right", edgeColor(r.raw_top_bps))}>{bps(r.raw_top_bps, 2)}</td>}
                <td className={cn("px-1.5 py-0.5 text-right", edgeColor(r.gross_bps))}>{bps(r.gross_bps, 2)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-muted">{r.fees_bps.toFixed(1)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-muted">{r.haircut_bps === null ? "–" : r.haircut_bps.toFixed(2)}</td>
                <td className={cn("px-1.5 py-0.5 text-right font-semibold", edgeColor(r.net_bps))}>{bps(r.net_bps)}</td>
                <td className={cn("px-1.5 py-0.5 text-right", edgeColor(r.zero_fee_bps))}>{bps(r.zero_fee_bps, 2)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-secondary whitespace-nowrap">
                  {r.pos_share_pct.toFixed(2)} / <span className={r.zero_pos_share_pct > 0 ? "text-buy" : ""}>{r.zero_pos_share_pct.toFixed(2)}</span>
                </td>
                <td className="px-1.5 py-0.5 text-right text-text-secondary whitespace-nowrap">
                  {r.episodes} / {r.zero_episodes}
                </td>
                <td className="px-1.5 py-0.5 text-right text-text-secondary whitespace-nowrap">
                  {r.usd_per_h.toFixed(2)} / <span className={r.zero_usd_per_h > 0 ? "text-buy" : ""}>{r.zero_usd_per_h.toFixed(2)}</span>
                </td>
                <td className="px-1.5 py-0.5 text-right text-text-secondary whitespace-nowrap">
                  {bps(r.best_net_bps)} / {bps(r.best_zero_bps, 2)}
                </td>
                <td className="px-1.5 py-0.5">
                  <MiniHist r={r} edges={edges} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

/** Closed positive episodes, newest first. */
export function ArbOppFeed() {
  const state = useArbStore((s) => s.state);
  const opps = state?.opps ?? [];
  return (
    <Panel title="Opportunity feed" right="closed episodes edge > 0 · retail = after fees + haircut">
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-left")}>Start</th>
            <th className={cn(TH, "text-left")}>Route</th>
            <th className={cn(TH, "text-left")}>Case</th>
            <th className={cn(TH, "text-right")}>Dur ms</th>
            <th className={cn(TH, "text-right")}>First</th>
            <th className={cn(TH, "text-right")}>Peak</th>
            <th className={cn(TH, "text-right")}>$ first</th>
          </tr>
        </thead>
        <tbody>
          {opps.map((o, i) => (
            <tr key={`${o.start}-${o.key}-${i}`} className="border-b border-bg-border/40">
              <td className="px-1.5 py-0.5 text-text-muted whitespace-nowrap">{fmtTime(o.start)}</td>
              <td className="px-1.5 py-0.5 text-text-primary whitespace-nowrap">{routeLabel(o)}</td>
              <td className={cn("px-1.5 py-0.5", o.fee_case === "retail" ? "text-buy font-semibold" : "text-info")}>{o.fee_case === "retail" ? "RETAIL" : "0-fee"}</td>
              <td className="px-1.5 py-0.5 text-right text-text-secondary">{o.duration_ms}</td>
              <td className="px-1.5 py-0.5 text-right text-buy">{bps(o.first_bps, 2)}</td>
              <td className="px-1.5 py-0.5 text-right text-buy">{bps(o.peak_bps, 2)}</td>
              <td className="px-1.5 py-0.5 text-right text-text-secondary">{((o.first_bps / 1e4) * o.notional_usd).toFixed(2)}</td>
            </tr>
          ))}
          {opps.length === 0 && (
            <tr>
              <td colSpan={7} className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">
                No positive episode yet: books overlap
              </td>
            </tr>
          )}
        </tbody>
      </table>
    </Panel>
  );
}

/** Paper would-trades with their outcome after the latency. */
export function ArbTrades() {
  const trades = useArbStore((s) => s.trades);
  const lat = useArbStore((s) => s.state?.config.latency_ms);
  return (
    <Panel title="Would-trade log" right={`hypothetical IOC pair at the signal, re-priced ${lat ?? "–"} ms later on the live books`} footer={<span>{trades.length} shown · outcome net = realised gross − fees of the case (no haircut)</span>}>
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-left")}>Time</th>
            <th className={cn(TH, "text-left")}>Route</th>
            <th className={cn(TH, "text-left")}>Case</th>
            <th className={cn(TH, "text-right")}>$</th>
            <th className={cn(TH, "text-right")} title="gross at the signal">Sig gross</th>
            <th className={cn(TH, "text-right")} title="edge that fired (net or zero-fee)">Sig edge</th>
            <th className={cn(TH, "text-right")}>Out gross</th>
            <th className={cn(TH, "text-right")}>Out net</th>
            <th className={cn(TH, "text-right")}>P&amp;L</th>
            <th className={cn(TH, "text-right")}>ms</th>
          </tr>
        </thead>
        <tbody>
          {trades.map((t) => (
            <tr key={t.id} className="border-b border-bg-border/40">
              <td className="px-1.5 py-0.5 text-text-muted whitespace-nowrap">{fmtTime(t.timestamp)}</td>
              <td className="px-1.5 py-0.5 text-text-primary whitespace-nowrap">{routeLabel(t)}</td>
              <td className={cn("px-1.5 py-0.5", t.fee_case === "retail" ? "text-buy font-semibold" : "text-info")}>{t.fee_case === "retail" ? "RETAIL" : "0-fee"}</td>
              <td className="px-1.5 py-0.5 text-right text-text-secondary">{Math.round(t.notional_usd).toLocaleString("en-US")}</td>
              <td className={cn("px-1.5 py-0.5 text-right", edgeColor(t.signal_gross_bps))}>{bps(t.signal_gross_bps, 2)}</td>
              <td className={cn("px-1.5 py-0.5 text-right", edgeColor(t.signal_edge_bps))}>{bps(t.signal_edge_bps, 2)}</td>
              <td className={cn("px-1.5 py-0.5 text-right", edgeColor(t.outcome_gross_bps))}>{bps(t.outcome_gross_bps, 2)}</td>
              <td className={cn("px-1.5 py-0.5 text-right font-semibold", edgeColor(t.outcome_net_bps))}>{bps(t.outcome_net_bps, 2)}</td>
              <td className={cn("px-1.5 py-0.5 text-right", pnlColor(t.pnl_usd ?? 0))}>{t.pnl_usd === null ? "–" : fmtUsd(t.pnl_usd)}</td>
              <td className="px-1.5 py-0.5 text-right text-text-muted">{t.delay_ms}</td>
            </tr>
          ))}
          {trades.length === 0 && (
            <tr>
              <td colSpan={10} className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">
                No signal has crossed a threshold yet
              </td>
            </tr>
          )}
        </tbody>
      </table>
    </Panel>
  );
}

function countdown(iso: string | null, nowIso: string | undefined): string {
  if (!iso || !nowIso) return "–";
  const s = Math.max(0, Math.round((Date.parse(iso) - Date.parse(nowIso)) / 1000));
  return `${Math.floor(s / 3600)}h${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
}

/** Funding / basis / carry per perp. */
export function ArbFundingTable() {
  const state = useArbStore((s) => s.state);
  const coin = useArbStore((s) => s.coin);
  const setCoin = useArbStore((s) => s.setCoin);
  const rows = state?.funding ?? [];
  const c = state?.config;
  return (
    <Panel
      title="Funding / basis / carry"
      right={c ? `carry = long spot + short perp, ${c.carry_rt_cost_bps} bps round trip over ${c.carry_hold_days} d, capital 1 + 1/${c.carry_leverage}` : undefined}
    >
      {rows.length === 0 ? (
        <EmptyState label="Polling Binance / Bybit / OKX…" />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className={cn(TH, "text-left")}>Perp</th>
              <th className={cn(TH, "text-right")} title="current period (next settlement), bps">Pred</th>
              <th className={cn(TH, "text-right")}>APR</th>
              <th className={cn(TH, "text-right")}>Last</th>
              <th className={cn(TH, "text-right")}>7d APR</th>
              <th className={cn(TH, "text-right")}>30d APR</th>
              <th className={cn(TH, "text-right")} title="share of negative prints, 30 d">Neg</th>
              <th className={cn(TH, "text-right")} title="mark / index - 1">Basis</th>
              <th className={cn(TH, "text-right")}>Next</th>
              <th className={cn(TH, "text-right")} title="net carry APR on capital at the current rate">Carry now</th>
              <th className={cn(TH, "text-right")} title="net carry APR on capital at the 30-day mean">Carry 30d</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((f) => (
              <tr
                key={`${f.coin}-${f.venue}`}
                onClick={() => setCoin(f.coin)}
                className={cn("border-b border-bg-border/40 cursor-pointer hover:bg-bg-tertiary/60", f.coin === coin && "bg-bg-tertiary/50")}
              >
                <td className="px-1.5 py-0.5 text-text-primary whitespace-nowrap">
                  {f.coin} <span style={{ color: VENUE_COLOR[f.venue] }}>{f.venue}</span>
                  {f.interval_h !== 8 && <span className="text-text-muted"> {f.interval_h}h</span>}
                  {f.error && <span className="text-sell" title={f.error}> !</span>}
                </td>
                <td className={cn("px-1.5 py-0.5 text-right", edgeColor(f.predicted_bps))}>{bps(f.predicted_bps, 2)}</td>
                <td className={cn("px-1.5 py-0.5 text-right", edgeColor(f.predicted_apr_pct))}>{pct(f.predicted_apr_pct)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-secondary">{bps(f.last_bps, 2)}</td>
                <td className={cn("px-1.5 py-0.5 text-right", edgeColor(f.avg7d_apr_pct))}>{pct(f.avg7d_apr_pct)}</td>
                <td className={cn("px-1.5 py-0.5 text-right", edgeColor(f.avg30d_apr_pct))}>{pct(f.avg30d_apr_pct)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-muted">{f.neg_share_30d_pct === null ? "–" : `${f.neg_share_30d_pct.toFixed(0)}%`}</td>
                <td className={cn("px-1.5 py-0.5 text-right", edgeColor(f.basis_bps))}>{bps(f.basis_bps, 2)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-muted">{countdown(f.next_funding, state?.timestamp)}</td>
                <td className={cn("px-1.5 py-0.5 text-right font-semibold", edgeColor(f.carry_now_apr_pct))}>{pct(f.carry_now_apr_pct)}</td>
                <td className={cn("px-1.5 py-0.5 text-right font-semibold", edgeColor(f.carry_30d_apr_pct))}>{pct(f.carry_30d_apr_pct)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

/** Settled funding APR per venue for the selected coin (30 d). */
export function ArbFundingChart() {
  const prints = useArbStore((s) => s.fundingPrints);
  const coin = useArbStore((s) => s.coin);
  const { data, venues } = useMemo(() => {
    const rows = prints.filter((p) => p.coin === coin);
    const vs = Array.from(new Set(rows.map((p) => p.venue))).sort();
    // align on 8 h-ish buckets (prints settle on the hour)
    const byT = new Map<number, Record<string, number>>();
    for (const p of rows) {
      const t = Math.round(p.time / 3600) * 3600;
      const r = byT.get(t) ?? { t };
      r[p.venue] = p.apr_pct;
      byT.set(t, r);
    }
    return { data: Array.from(byT.values()).sort((a, b) => a.t - b.t), venues: vs };
  }, [prints, coin]);
  return (
    <Panel title={`Funding history · ${coin}`} right="settled prints, annualised %, 30 d · click a row in the table to switch coin">
      {data.length < 2 ? (
        <EmptyState label="Loading funding history…" />
      ) : (
        <div className="h-full w-full p-1">
          <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
            <LineChart data={data} margin={{ top: 8, right: 14, left: 0, bottom: 0 }}>
              <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
              <XAxis
                dataKey="t"
                type="number"
                domain={["dataMin", "dataMax"]}
                tickFormatter={(v: number) => new Date(v * 1000).toLocaleDateString("en-US", { month: "2-digit", day: "2-digit" })}
                tick={AXIS_TICK}
                axisLine={{ stroke: "#1e2633" }}
                tickLine={false}
              />
              <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={40} unit="%" />
              <ReferenceLine y={0} stroke="#5d6878" strokeDasharray="4 3" />
              <Tooltip
                contentStyle={TOOLTIP_STYLE}
                labelFormatter={(v) => new Date(Number(v) * 1000).toLocaleString("en-US", { hour12: false })}
                formatter={(v) => `${Number(v).toFixed(2)}%`}
              />
              <Legend iconType="plainline" wrapperStyle={{ fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" }} />
              {venues.map((v) => (
                <Line key={v} type="stepAfter" dataKey={v} name={v} stroke={VENUE_COLOR[v] ?? "#9aa4b2"} dot={false} strokeWidth={1.4} connectNulls isAnimationActive={false} />
              ))}
            </LineChart>
          </ResponsiveContainer>
        </div>
      )}
    </Panel>
  );
}

/** Perp basis (mark / index − 1) per venue for the selected coin, this run. */
export function ArbBasisChart() {
  const basis = useArbStore((s) => s.basis);
  const coin = useArbStore((s) => s.coin);
  const { data, venues } = useMemo(() => {
    const rows = basis.filter((p) => p.coin === coin && p.basis_bps !== null);
    const vs = Array.from(new Set(rows.map((p) => p.venue))).sort();
    const byT = new Map<number, Record<string, number>>();
    for (const p of rows) {
      const t = Math.round(p.time / 30) * 30;
      const r = byT.get(t) ?? { t };
      r[p.venue] = p.basis_bps as number;
      byT.set(t, r);
    }
    return { data: Array.from(byT.values()).sort((a, b) => a.t - b.t), venues: vs };
  }, [basis, coin]);
  return (
    <Panel title={`Basis · ${coin}`} right="perp mark vs index, bps (snapshots every 30 s, refreshed each minute)">
      {data.length < 2 ? (
        <EmptyState label="Needs a minute of snapshots…" />
      ) : (
        <div className="h-full w-full p-1">
          <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
            <LineChart data={data} margin={{ top: 8, right: 14, left: 0, bottom: 0 }}>
              <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
              <XAxis
                dataKey="t"
                type="number"
                domain={["dataMin", "dataMax"]}
                tickFormatter={(v: number) => new Date(v * 1000).toLocaleTimeString("en-US", { hour12: false, hour: "2-digit", minute: "2-digit" })}
                tick={AXIS_TICK}
                axisLine={{ stroke: "#1e2633" }}
                tickLine={false}
              />
              <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={40} domain={["auto", "auto"]} />
              <ReferenceLine y={0} stroke="#5d6878" strokeDasharray="4 3" />
              <Tooltip contentStyle={TOOLTIP_STYLE} labelFormatter={(v) => new Date(Number(v) * 1000).toLocaleTimeString("en-US", { hour12: false })} formatter={(v) => `${Number(v).toFixed(2)} bps`} />
              <Legend iconType="plainline" wrapperStyle={{ fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" }} />
              {venues.map((v) => (
                <Line key={v} type="monotone" dataKey={v} name={v} stroke={VENUE_COLOR[v] ?? "#9aa4b2"} dot={false} strokeWidth={1.4} connectNulls isAnimationActive={false} />
              ))}
            </LineChart>
          </ResponsiveContainer>
        </div>
      )}
    </Panel>
  );
}

/** Top of every book the monitor uses. */
export function ArbBooks() {
  const state = useArbStore((s) => s.state);
  const books = state?.books ?? [];
  return (
    <Panel title="Books" right="top of book, local receive age, EWMA σ per tick">
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-left")}>Book</th>
            <th className={cn(TH, "text-right")}>Bid</th>
            <th className={cn(TH, "text-right")}>Ask</th>
            <th className={cn(TH, "text-right")}>Sprd</th>
            <th className={cn(TH, "text-right")}>Age</th>
            <th className={cn(TH, "text-right")}>σ</th>
          </tr>
        </thead>
        <tbody>
          {books.map((b) => (
            <tr key={`${b.symbol}-${b.venue}`} className="border-b border-bg-border/40">
              <td className="px-1.5 py-0.5 whitespace-nowrap">
                <span className={b.fresh ? "text-buy" : "text-sell"}>●</span> <span className="text-text-primary">{b.symbol}</span>{" "}
                <span style={{ color: VENUE_COLOR[b.venue] }}>{SHORT[b.venue] ?? b.venue}</span>
              </td>
              <td className="px-1.5 py-0.5 text-right text-buy">{b.bid ?? "–"}</td>
              <td className="px-1.5 py-0.5 text-right text-sell">{b.ask ?? "–"}</td>
              <td className="px-1.5 py-0.5 text-right text-text-secondary">{b.spread_bps === null ? "–" : b.spread_bps.toFixed(2)}</td>
              <td className={cn("px-1.5 py-0.5 text-right", (b.age_ms ?? 0) > 1000 ? "text-warn" : "text-text-muted")}>{b.age_ms ?? "–"}</td>
              <td className="px-1.5 py-0.5 text-right text-text-muted">{b.sigma_tick_bps.toFixed(3)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}
