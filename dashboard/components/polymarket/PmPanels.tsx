/**
 * S5 Polymarket page panels (paper rewards maker, `pm_bot`). Terminal style:
 * `.panel` cards with the salmon title tab. Data comes from `usePmStore`
 * (fed by `usePmFeed`). YES prices in cents; inventory > 0 = long YES.
 */
"use client";

import { useMemo } from "react";
import { CartesianGrid, Legend, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { EmptyState } from "@/components/ui/EmptyState";
import { Tile } from "@/components/ui/Tile";
import { RC_INIT } from "@/components/charts/chartTheme";
import { cents, shares, usePmStore } from "@/lib/pmApi";
import { cn, fmtTime, fmtUsd, pnlColor } from "@/lib/utils";
import type { PmMarket } from "@/types";

const AXIS_TICK = { fill: "#5d6878", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const TH = "font-normal px-1.5 py-1";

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

const STATE_CLS: Record<string, string> = {
  quoting: "text-buy",
  one_sided: "text-warn",
  pulled: "text-sell",
};

interface LadderRow {
  price: number;
  size: number;
  side: "bid" | "ask";
  band: boolean;
}

function useSelectedMarket(): PmMarket | null {
  const state = usePmStore((s) => s.state);
  const selected = usePmStore((s) => s.selected);
  if (!state || state.markets.length === 0) return null;
  return state.markets.find((m) => m.condition_id === selected) ?? state.markets[0];
}

/** KPI strip: rewards vs trade P&L vs risk. */
export function PmSummary() {
  const state = usePmStore((s) => s.state);
  const connected = usePmStore((s) => s.connected);
  if (!state) return <Panel title="Polymarket paper MM"><EmptyState label="Waiting for pm_bot (:8082)…" /></Panel>;
  const t = state.totals;
  const hours = Math.max(1e-9, (Date.parse(state.timestamp) - Date.parse(state.started_at)) / 3.6e6);
  return (
    <Panel
      title="Polymarket paper MM"
      right={
        <span>
          run {state.run_id} · {hours.toFixed(1)} h · feed{" "}
          <span className={connected && state.ws_connected ? "text-buy" : "text-sell"}>{connected && state.ws_connected ? "live" : "down"}</span> · PAPER
        </span>
      }
    >
      <div className="grid grid-cols-4 lg:grid-cols-8 gap-1.5 p-2">
        <Tile label="Rewards">
          <span className="font-data text-sm text-buy">{fmtUsd(t.rewards_usd)}</span>
        </Tile>
        <Tile label="Trade P&L">
          <span className={cn("font-data text-sm", pnlColor(t.trade_pnl))}>{fmtUsd(t.trade_pnl)}</span>
        </Tile>
        <Tile label="Net">
          <span className={cn("font-data text-sm font-semibold", pnlColor(t.net))}>{fmtUsd(t.net)}</span>
        </Tile>
        <Tile label="Reward rate">
          <span className="font-data text-sm text-text-primary">${t.reward_rate_day.toFixed(1)}/d</span>
        </Tile>
        <Tile label="Worst case">
          <span className={cn("font-data text-sm", t.worst_loss > 0 ? "text-warn" : "text-text-secondary")}>-${t.worst_loss.toFixed(0)}</span>
        </Tile>
        <Tile label="Capital quoted">
          <span className="font-data text-sm text-text-primary">${t.capital_usd.toFixed(0)}</span>
        </Tile>
        <Tile label="Fills">
          <span className="font-data text-sm text-text-primary">{t.fills}</span>
        </Tile>
        <Tile label="Quoting">
          <span className="font-data text-sm text-text-primary">
            {t.markets_quoting}/{state.markets.length}
          </span>
        </Tile>
      </div>
    </Panel>
  );
}

/** Markets we make: state, reward share, accrual, inventory. Click a row for its book. */
export function PmMarkets() {
  const state = usePmStore((s) => s.state);
  const selected = usePmStore((s) => s.selected);
  const select = usePmStore((s) => s.select);
  const markets = state?.markets ?? [];
  const active = selected ?? markets[0]?.condition_id;
  return (
    <Panel title="Markets" right={state?.last_selection ? `selected ${fmtTime(state.last_selection)}` : undefined}>
      {markets.length === 0 ? (
        <EmptyState label="No markets selected yet" />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className={cn(TH, "text-left")}>Market</th>
              <th className={cn(TH, "text-right")}>Pool/d</th>
              <th className={cn(TH, "text-right")}>Mid</th>
              <th className={cn(TH, "text-left")}>State</th>
              <th className={cn(TH, "text-right")} title="last / mean share of the minute samples">Share</th>
              <th className={cn(TH, "text-right")}>$/day</th>
              <th className={cn(TH, "text-right")}>Rewards</th>
              <th className={cn(TH, "text-right")}>Trade</th>
              <th className={cn(TH, "text-right")}>Prints</th>
            </tr>
          </thead>
          <tbody>
            {markets.map((m) => (
              <tr
                key={m.condition_id}
                onClick={() => select(m.condition_id)}
                className={cn(
                  "border-b border-bg-border/40 cursor-pointer hover:bg-bg-tertiary/60",
                  m.condition_id === active && "bg-bg-tertiary",
                )}
              >
                <td className="px-1.5 py-0.5 text-text-primary max-w-[260px] truncate" title={m.question}>
                  {m.question}
                </td>
                <td className="px-1.5 py-0.5 text-right text-text-secondary">${m.pool_per_day.toFixed(0)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-primary">{cents(m.mid)}</td>
                <td className={cn("px-1.5 py-0.5", STATE_CLS[m.state] ?? "text-text-secondary")} title={m.pull_reason ?? undefined}>
                  {m.state === "pulled" && m.pull_reason ? m.pull_reason.replace(/_/g, " ") : m.state.replace("_", " ")}
                </td>
                <td className="px-1.5 py-0.5 text-right text-text-secondary">
                  {(m.last_share * 100).toFixed(1)}/{(m.mean_share * 100).toFixed(1)}%
                </td>
                <td className="px-1.5 py-0.5 text-right text-text-primary">{m.reward_rate_day.toFixed(1)}</td>
                <td className="px-1.5 py-0.5 text-right text-buy">{fmtUsd(m.rewards_usd)}</td>
                <td className={cn("px-1.5 py-0.5 text-right", pnlColor(m.trade_pnl))}>{fmtUsd(m.trade_pnl)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-muted">{m.prints}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

/** YES book ladder of the selected market with our quotes and the reward band. */
export function PmBook() {
  const m = useSelectedMarket();
  const rows = useMemo(() => {
    if (!m) return [];
    const band = m.max_spread_c / 100;
    const mid = m.adj_mid;
    const inBand = (p: number) => mid !== null && Math.abs(p - mid) < band;
    const asks: LadderRow[] = m.asks.slice(0, 8).map((l) => ({ ...l, side: "ask", band: inBand(l.price) }));
    const bids: LadderRow[] = m.bids.slice(0, 8).map((l) => ({ ...l, side: "bid", band: inBand(l.price) }));
    // Our quotes as their own rows if their price is not a displayed level.
    const add = (q: PmMarket["our_bid"], side: "bid" | "ask", list: LadderRow[]) => {
      if (q && !list.some((l) => Math.abs(l.price - q.price) < 1e-9)) list.push({ price: q.price, size: 0, side, band: inBand(q.price) });
    };
    add(m.our_ask, "ask", asks);
    add(m.our_bid, "bid", bids);
    asks.sort((a, b) => b.price - a.price);
    bids.sort((a, b) => b.price - a.price);
    return [...asks, null, ...bids];
  }, [m]);
  if (!m) return <Panel title="Book + our quotes"><EmptyState label="No market" /></Panel>;
  const maxSize = Math.max(1, ...m.bids.slice(0, 8).map((l) => l.size), ...m.asks.slice(0, 8).map((l) => l.size));
  const ours = (side: "bid" | "ask", price: number) => {
    const q = side === "bid" ? m.our_bid : m.our_ask;
    return q && Math.abs(q.price - price) < 1e-9 ? q : null;
  };
  return (
    <Panel
      title="Book + our quotes"
      right={<span className="max-w-[260px] truncate inline-block align-bottom" title={m.question}>{m.question}</span>}
      footer={
        <span>
          adj mid {cents(m.adj_mid, 2)} · band ±{m.max_spread_c}¢ · min {shares(m.min_size)} · tick {cents(m.tick, 1)} · tinted = scores
        </span>
      }
    >
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-right")}>Price</th>
            <th className={cn(TH, "text-right")}>Size</th>
            <th className={cn(TH, "text-left w-1/3")}>Depth</th>
            <th className={cn(TH, "text-right")}>Ours</th>
            <th className={cn(TH, "text-right")}>Ahead</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r, i) =>
            r === null ? (
              <tr key={`mid-${i}`} className="border-y border-bg-border">
                <td colSpan={5} className="px-1.5 py-0.5 text-center text-text-muted">
                  mid {cents(m.mid, 2)} · spread {m.best_bid !== null && m.best_ask !== null ? cents(m.best_ask - m.best_bid, 1) : "–"}
                </td>
              </tr>
            ) : (
              <tr key={`${r.side}-${r.price}`} className={cn(r.band && "bg-accent/[0.06]")}>
                <td className={cn("px-1.5 py-0.5 text-right", r.side === "bid" ? "text-buy" : "text-sell")}>{cents(r.price, 1)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-primary">{r.size > 0 ? shares(r.size) : ""}</td>
                <td className="px-1.5 py-0.5">
                  <div
                    className={cn("h-2 rounded-[1px]", r.side === "bid" ? "bg-buy/40" : "bg-sell/40")}
                    style={{ width: `${Math.min(100, (r.size / maxSize) * 100)}%` }}
                  />
                </td>
                {(() => {
                  const q = ours(r.side, r.price);
                  return (
                    <>
                      <td className={cn("px-1.5 py-0.5 text-right", q ? "text-accent font-semibold" : "")}>
                        {q ? `${shares(q.size)}${q.live ? "" : " …"}` : ""}
                      </td>
                      <td className="px-1.5 py-0.5 text-right text-text-muted">{q ? shares(q.ahead) : ""}</td>
                    </>
                  );
                })()}
              </tr>
            ),
          )}
        </tbody>
      </table>
    </Panel>
  );
}

/** Inventory per outcome and its worst case (resolution against us). */
export function PmInventory() {
  const state = usePmStore((s) => s.state);
  const markets = state?.markets ?? [];
  const maxWorst = Math.max(1, ...markets.map((m) => m.worst_loss));
  return (
    <Panel title="Inventory per outcome" right="worst case = position resolves against us, at the mid">
      {markets.length === 0 ? (
        <EmptyState label="No markets" />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className={cn(TH, "text-left")}>Market</th>
              <th className={cn(TH, "text-right")}>YES</th>
              <th className={cn(TH, "text-right")}>NO</th>
              <th className={cn(TH, "text-right")}>Cash</th>
              <th className={cn(TH, "text-right")}>Worst</th>
              <th className={cn(TH, "text-left w-1/4")} />
            </tr>
          </thead>
          <tbody>
            {markets.map((m) => (
              <tr key={m.condition_id} className="border-b border-bg-border/40">
                <td className="px-1.5 py-0.5 text-text-secondary max-w-[200px] truncate" title={m.question}>
                  {m.question}
                </td>
                <td className={cn("px-1.5 py-0.5 text-right", m.yes_shares > 0 ? "text-buy" : "text-text-muted")} title={m.outcome_yes}>
                  {shares(m.yes_shares)}
                </td>
                <td className={cn("px-1.5 py-0.5 text-right", m.no_shares > 0 ? "text-sell" : "text-text-muted")} title={m.outcome_no}>
                  {shares(m.no_shares)}
                </td>
                <td className={cn("px-1.5 py-0.5 text-right", pnlColor(m.cash))}>{fmtUsd(m.cash)}</td>
                <td className={cn("px-1.5 py-0.5 text-right", m.worst_loss > 0 ? "text-warn" : "text-text-muted")}>-${m.worst_loss.toFixed(0)}</td>
                <td className="px-1.5 py-0.5">
                  <div className="h-2 rounded-[1px] bg-warn/50" style={{ width: `${(m.worst_loss / maxWorst) * 100}%` }} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

/** Cumulative rewards vs trade P&L over the run (per-minute marks). */
export function PmRewardsChart() {
  const pnl = usePmStore((s) => s.pnl);
  const state = usePmStore((s) => s.state);
  const data = useMemo(() => {
    const rows = pnl.map((p) => ({ t: p.time, rewards: p.rewards_usd, trade: p.trade_pnl, net: p.net }));
    if (state) {
      const t = Math.floor(Date.parse(state.timestamp) / 1000);
      if (rows.length === 0 || rows[rows.length - 1].t < t - 5) {
        rows.push({ t, rewards: state.totals.rewards_usd, trade: state.totals.trade_pnl, net: state.totals.net });
      }
    }
    return rows;
  }, [pnl, state]);
  return (
    <Panel title="Rewards vs trade P&L" right="USD, cumulative this run">
      {data.length < 2 ? (
        <EmptyState label="Needs a few minutes of marks…" />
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
              <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={44} domain={["auto", "auto"]} />
              <ReferenceLine y={0} stroke="#5d6878" strokeDasharray="4 3" />
              <Tooltip
                contentStyle={{ background: "#0c1118", border: "1px solid #1e2633", fontSize: 11, fontFamily: "var(--font-jetbrains-mono)" }}
                labelFormatter={(v) => new Date(Number(v) * 1000).toLocaleTimeString("en-US", { hour12: false })}
                formatter={(v) => `$${Number(v).toFixed(2)}`}
              />
              <Legend iconType="plainline" wrapperStyle={{ fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" }} />
              <Line type="monotone" dataKey="rewards" name="rewards" stroke="#3ddc84" dot={false} strokeWidth={1.5} isAnimationActive={false} />
              <Line type="monotone" dataKey="trade" name="trade P&L" stroke="#5aa9ff" dot={false} strokeWidth={1.5} isAnimationActive={false} />
              <Line type="monotone" dataKey="net" name="net" stroke="#f0a6ac" dot={false} strokeWidth={2} isAnimationActive={false} />
            </LineChart>
          </ResponsiveContainer>
        </div>
      )}
    </Panel>
  );
}

/** Our paper fills (newest first). */
export function PmFills() {
  const fills = usePmStore((s) => s.fills);
  return (
    <Panel title="Paper fills" footer={<span>{fills.length} fills this run · bid = bought YES, ask = sold YES (bought NO)</span>}>
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-left")}>Time</th>
            <th className={cn(TH, "text-left")}>Market</th>
            <th className={cn(TH, "text-left")}>Side</th>
            <th className={cn(TH, "text-right")}>Price</th>
            <th className={cn(TH, "text-right")}>Size</th>
            <th className={cn(TH, "text-right")}>Mid</th>
          </tr>
        </thead>
        <tbody>
          {fills.map((f, i) => (
            <tr key={`${f.timestamp}-${i}`} className="border-b border-bg-border/40">
              <td className="px-1.5 py-0.5 text-text-secondary whitespace-nowrap">{fmtTime(f.timestamp)}</td>
              <td className="px-1.5 py-0.5 text-text-secondary max-w-[200px] truncate" title={f.question}>
                {f.question}
              </td>
              <td className={cn("px-1.5 py-0.5 font-semibold", f.side === "bid" ? "text-buy" : "text-sell")}>
                {f.side === "bid" ? "BUY YES" : "SELL YES"}
                {f.through ? " ⇣" : ""}
              </td>
              <td className="px-1.5 py-0.5 text-right text-text-primary">{cents(f.price)}</td>
              <td className="px-1.5 py-0.5 text-right text-text-primary">{shares(f.size)}</td>
              <td className="px-1.5 py-0.5 text-right text-text-muted">{cents(f.mid)}</td>
            </tr>
          ))}
          {fills.length === 0 && (
            <tr>
              <td colSpan={6} className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">
                No fills yet: rewarded markets are quiet
              </td>
            </tr>
          )}
        </tbody>
      </table>
    </Panel>
  );
}

const EVENT_CLS: Record<string, string> = {
  jump: "text-sell",
  print_burst: "text-sell",
  pulled: "text-warn",
  resumed: "text-buy",
  selected: "text-info",
  deselected: "text-text-muted",
  ws: "text-text-muted",
};

/** Guard triggers, pulls / resumes, selection changes, feed state. */
export function PmEvents() {
  const events = usePmStore((s) => s.events);
  return (
    <Panel title="Risk / jump events">
      <table className="w-full font-data text-xs border-collapse">
        <tbody>
          {events.map((e, i) => (
            <tr key={`${e.timestamp}-${i}`} className="border-b border-bg-border/40 align-top">
              <td className="px-1.5 py-0.5 text-text-muted whitespace-nowrap">{fmtTime(e.timestamp)}</td>
              <td className={cn("px-1.5 py-0.5 whitespace-nowrap", EVENT_CLS[e.kind] ?? "text-text-secondary")}>{e.kind.replace("_", " ")}</td>
              <td className="px-1.5 py-0.5 text-text-secondary">
                {e.question && <span className="text-text-primary">{e.question} · </span>}
                {e.detail}
              </td>
            </tr>
          ))}
          {events.length === 0 && (
            <tr>
              <td className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">No events</td>
            </tr>
          )}
        </tbody>
      </table>
    </Panel>
  );
}

/** What the selector scored and why markets were or were not taken. */
export function PmCandidates() {
  const state = usePmStore((s) => s.state);
  const cands = state?.candidates ?? [];
  return (
    <Panel title="Market selector" right="est. $/day = pool x our share vs the displayed crowd (lower bound)">
      {cands.length === 0 ? (
        <EmptyState label="No scan yet" />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className={cn(TH, "text-left")}>Market</th>
              <th className={cn(TH, "text-right")}>Pool/d</th>
              <th className={cn(TH, "text-right")}>Price</th>
              <th className={cn(TH, "text-right")}>Est share</th>
              <th className={cn(TH, "text-right")}>Est $/d</th>
              <th className={cn(TH, "text-left")}>Decision</th>
            </tr>
          </thead>
          <tbody>
            {cands.map((c) => (
              <tr key={c.condition_id} className="border-b border-bg-border/40">
                <td className="px-1.5 py-0.5 text-text-secondary max-w-[260px] truncate" title={c.question}>
                  {c.question}
                </td>
                <td className="px-1.5 py-0.5 text-right text-text-secondary">${c.pool_per_day.toFixed(0)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-primary">{cents(c.price)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-primary">{c.est_share === null ? "–" : `${(c.est_share * 100).toFixed(1)}%`}</td>
                <td className="px-1.5 py-0.5 text-right text-text-primary">{c.est_reward_day === null ? "–" : c.est_reward_day.toFixed(1)}</td>
                <td className={cn("px-1.5 py-0.5", c.selected ? "text-buy" : "text-text-muted")}>{c.selected ? "making" : (c.reject ?? "ranked lower")}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}
