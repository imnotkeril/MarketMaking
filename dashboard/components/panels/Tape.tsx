/**
 * Panel 1.5 — Tape (ref-1).
 * Market prints from the tick stream merged with OUR paper fills (fillStore),
 * newest first. Columns: TIME | SIDE | SIZE | PRICE | EXCH | AGGRESSOR | OURS? |
 * P&L | FLAGS.
 * - Aggressor of a market print = its side (buy lifts the ask, sell hits the
 *   bid); our fills are passive (maker) by construction.
 * - LARGE tiers use USD notional against the shared threshold (uiStore):
 *   LARGE >= threshold, !! LARGE >= 5x threshold — same meaning for every pair.
 * Filter ALL / LARGE ONLY / OURS ONLY; the feed freezes while hovered.
 */
"use client";

import { useMemo, useRef, useState } from "react";
import { useMarketStore } from "@/stores/marketStore";
import { useFillStore } from "@/stores/fillStore";
import { fmtUsdCompact, useUiStore } from "@/stores/uiStore";
import { useBaseAsset } from "@/hooks/usePair";
import { cn, fmtTime, fmtUsd, pnlColor } from "@/lib/utils";
import type { Fill, Trade } from "@/types";

type Filter = "ALL" | "LARGE" | "OURS";

const MAX_VISIBLE_ROWS = 80; // cap DOM rows — only the top of the feed is visible
const XLARGE_MULT = 5;

interface Row {
  key: string;
  t: number;
  iso: string;
  buy: boolean;
  size: number;
  price: number;
  usd: number;
  venue: string;
  ours: boolean;
  pnl: number | null;
}

const VENUE_CLS: Record<string, string> = {
  Binance: "text-warn",
  Coinbase: "text-info",
  Kraken: "text-regime-ranging",
};

function tradeRow(t: Trade): Row {
  return {
    key: `t:${t.venue}:${t.trade_id}`,
    t: Date.parse(t.timestamp),
    iso: t.timestamp,
    buy: t.side === "Buy",
    size: t.size,
    price: t.price,
    usd: t.size * t.price,
    venue: t.venue,
    ours: t.is_our_fill,
    pnl: null,
  };
}

function fillRow(f: Fill): Row {
  return {
    key: `f:${f.fill_id}`,
    t: Date.parse(f.timestamp),
    iso: f.timestamp,
    buy: f.side === "Buy",
    size: f.size,
    price: f.price,
    usd: f.size * f.price,
    venue: f.venue,
    ours: true,
    pnl: f.pnl,
  };
}

export function Tape() {
  const liveTape = useMarketStore((s) => s.tape);
  const fills = useFillStore((s) => s.fills);
  const largeUsd = useUiStore((s) => s.largePrintUsd);
  const base = useBaseAsset();
  const [filter, setFilter] = useState<Filter>("ALL");
  const [selected, setSelected] = useState<string | null>(null);
  const [paused, setPaused] = useState(false);
  const frozenRef = useRef<Row[]>([]);

  const merged = useMemo(() => {
    const trades = liveTape.map(tradeRow);
    // our fills inside the tape's time span (or the latest ones when no tape yet)
    const oldest = trades.length ? trades[trades.length - 1].t : -Infinity;
    const ours: Row[] = [];
    for (const f of fills) {
      const r = fillRow(f);
      if (r.t < oldest || ours.length >= MAX_VISIBLE_ROWS) break; // fills are newest-first
      ours.push(r);
    }
    return [...trades, ...ours].sort((a, b) => b.t - a.t);
  }, [liveTape, fills]);

  // Freeze the feed on hover so rows stop scrolling while the user reads them.
  const all = paused ? frozenRef.current : merged;

  const rows = useMemo(
    () =>
      all
        .filter((r) => (filter === "LARGE" ? r.usd >= largeUsd : filter === "OURS" ? r.ours : true))
        .slice(0, MAX_VISIBLE_ROWS),
    [all, filter, largeUsd],
  );

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Tape (Live)</h3>
        <div className="flex items-center gap-1">
          {(["ALL", "LARGE", "OURS"] as Filter[]).map((f) => (
            <button
              key={f}
              onClick={() => setFilter(f)}
              className={cn(
                "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                filter === f ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary",
              )}
            >
              {f === "LARGE" ? "Large Only" : f === "OURS" ? "Ours Only" : f}
            </button>
          ))}
        </div>
      </div>
      <div
        className="panel-body p-0 overflow-auto"
        onMouseEnter={() => {
          frozenRef.current = merged;
          setPaused(true);
        }}
        onMouseLeave={() => setPaused(false)}
      >
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-secondary z-10">
            <tr className="text-text-muted uppercase tracking-wide border-b border-bg-border">
              <th className="text-left font-normal px-1.5 py-1">Time</th>
              <th className="text-left font-normal px-1.5 py-1">Side</th>
              <th className="text-right font-normal px-1.5 py-1">Size ({base})</th>
              <th className="text-right font-normal px-1.5 py-1">Price</th>
              <th className="text-left font-normal px-1.5 py-1">Exch</th>
              <th className="text-left font-normal px-1.5 py-1">Aggressor</th>
              <th className="text-center font-normal px-1.5 py-1">Ours?</th>
              <th className="text-right font-normal px-1.5 py-1">P&amp;L</th>
              <th className="text-left font-normal px-1.5 py-1">Flags</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => {
              const isXLarge = r.usd >= largeUsd * XLARGE_MULT;
              const isLarge = r.usd >= largeUsd;
              return (
                <tr
                  key={r.key}
                  onClick={() => setSelected(r.key)}
                  className={cn(
                    "border-b border-bg-border/50 cursor-pointer transition-colors",
                    r.ours && "bg-buy/[0.07]",
                    isLarge && !r.ours && "bg-warn/[0.08]",
                    selected === r.key && "bg-info/15",
                    "hover:bg-bg-tertiary/70",
                  )}
                >
                  <td className="px-1.5 py-0.5 text-text-secondary whitespace-nowrap">{fmtTime(r.iso)}</td>
                  <td className={cn("px-1.5 py-0.5 font-semibold", r.buy ? "text-buy" : "text-sell")}>{r.buy ? "BUY" : "SELL"}</td>
                  <td className={cn("px-1.5 py-0.5 text-right", isLarge ? "text-text-primary font-semibold" : "text-text-primary")}>
                    {r.size.toFixed(4)}
                  </td>
                  <td className="px-1.5 py-0.5 text-right text-text-primary">
                    {r.price.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
                  </td>
                  <td className={cn("px-1.5 py-0.5", VENUE_CLS[r.venue] ?? "text-text-secondary")}>{r.venue}</td>
                  <td className="px-1.5 py-0.5 whitespace-nowrap">
                    {r.ours ? (
                      <span className="text-buy">Passive (maker)</span>
                    ) : (
                      <span className={r.buy ? "text-buy/80" : "text-sell/80"}>{r.buy ? "Lift ask" : "Hit bid"}</span>
                    )}
                  </td>
                  <td className="px-1.5 py-0.5 text-center">
                    {r.ours ? <span className="text-buy font-semibold">✓ FILL</span> : <span className="text-text-muted">—</span>}
                  </td>
                  <td className={cn("px-1.5 py-0.5 text-right", r.pnl === null ? "text-text-muted" : pnlColor(r.pnl))}>
                    {r.pnl === null ? "—" : fmtUsd(r.pnl)}
                  </td>
                  <td className="px-1.5 py-0.5 whitespace-nowrap">
                    {isXLarge ? (
                      <span className="text-sell font-bold">!! LARGE</span>
                    ) : isLarge ? (
                      <span className="text-warn">LARGE</span>
                    ) : (
                      <span className="text-text-muted">—</span>
                    )}
                  </td>
                </tr>
              );
            })}
            {rows.length === 0 && (
              <tr>
                <td colSpan={9} className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">
                  {filter === "ALL" ? "No trades yet" : filter === "LARGE" ? "No large prints in the feed" : "No fills of ours in the feed"}
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <div className="panel-footer flex items-center justify-between gap-2">
        <span>
          Aggressor: <span className="text-buy">Lift ask</span> = buyer took liquidity, <span className="text-sell">Hit bid</span> = seller
        </span>
        <span className="shrink-0">
          LARGE ≥ {fmtUsdCompact(largeUsd)} · !! ≥ {fmtUsdCompact(largeUsd * XLARGE_MULT)}
        </span>
      </div>
    </div>
  );
}
