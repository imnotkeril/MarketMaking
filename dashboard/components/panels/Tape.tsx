/**
 * Panel 1.5 — Tape (§9 Page 1, right column, full height).
 * Columns: TIME | SIDE | SIZE | PRICE | EXCH | AGGRESSOR | OURS? | P&L | FLAGS
 * Filter: ALL / LARGE ONLY / OURS ONLY. Our fills highlighted; LARGE (>10 ETH)
 * gets a yellow border, !! LARGE (>50 ETH) gets a red border + bold.
 * Auto-scroll, pause on hover. Click row -> highlight bubble in Print Chart
 * (selection broadcast via local state; cross-panel wiring is a stretch goal,
 * so this records the selected trade_id for future use).
 */
"use client";

import { useMemo, useRef, useState } from "react";
import { useMarketStore } from "@/stores/marketStore";
import { useBaseAsset } from "@/hooks/usePair";
import { cn, fmtTime } from "@/lib/utils";
import type { Trade } from "@/types";

type Filter = "ALL" | "LARGE" | "OURS";

const LARGE_THRESHOLD = 10; // ETH
const XLARGE_THRESHOLD = 50; // ETH
const MAX_VISIBLE_ROWS = 80; // cap DOM rows — only the top of the feed is visible

function aggressorLabel(t: Trade): string {
  // aggressor side hit the opposite resting side; "Aggressive (Hit)" / "Passive (Hit)"
  // is illustrative — derive a stable pseudo-flag from trade_id parity.
  const aggressive = t.trade_id.charCodeAt(0) % 2 === 0;
  return aggressive ? "Aggressive (Hit)" : "Passive (Hit)";
}

export function Tape() {
  const liveTape = useMarketStore((s) => s.tape);
  const base = useBaseAsset();
  const [filter, setFilter] = useState<Filter>("ALL");
  const [selected, setSelected] = useState<string | null>(null);
  const [paused, setPaused] = useState(false);
  const frozenRef = useRef<Trade[]>([]);

  // Freeze the feed on hover so rows stop scrolling while the user reads them.
  const tape = paused ? frozenRef.current : liveTape;

  const rows = useMemo(() => {
    return tape
      .filter((t) => {
        if (filter === "LARGE") return t.size > LARGE_THRESHOLD;
        if (filter === "OURS") return t.is_our_fill;
        return true;
      })
      .slice(0, MAX_VISIBLE_ROWS);
  }, [tape, filter]);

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
          frozenRef.current = liveTape;
          setPaused(true);
        }}
        onMouseLeave={() => setPaused(false)}
      >
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className="text-left font-normal px-1.5 py-1">Time</th>
              <th className="text-left font-normal px-1.5 py-1">Side</th>
              <th className="text-right font-normal px-1.5 py-1">Size</th>
              <th className="text-right font-normal px-1.5 py-1">Price</th>
              <th className="text-left font-normal px-1.5 py-1">Exch</th>
              <th className="text-left font-normal px-1.5 py-1">Aggressor</th>
              <th className="text-center font-normal px-1.5 py-1">Ours?</th>
              <th className="text-right font-normal px-1.5 py-1">P&amp;L</th>
              <th className="text-left font-normal px-1.5 py-1">Flags</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((t) => {
              const isXLarge = t.size > XLARGE_THRESHOLD;
              const isLarge = t.size > LARGE_THRESHOLD;
              return (
                <tr
                  key={t.trade_id}
                  onClick={() => setSelected(t.trade_id)}
                  className={cn(
                    "border-b border-bg-border/60 cursor-pointer transition-colors",
                    t.is_our_fill && "bg-info/5",
                    selected === t.trade_id && "bg-info/15",
                    isXLarge && "border-l-2 border-l-sell font-bold",
                    !isXLarge && isLarge && "border-l-2 border-l-warn",
                    "hover:bg-bg-tertiary/60",
                  )}
                >
                  <td className="px-1.5 py-0.5 text-text-secondary whitespace-nowrap">{fmtTime(t.timestamp)}</td>
                  <td className={cn("px-1.5 py-0.5 font-semibold", t.side === "Buy" ? "text-buy" : "text-sell")}>
                    {t.side === "Buy" ? "BUY" : "SELL"}
                  </td>
                  <td className="px-1.5 py-0.5 text-right text-text-primary">{t.size.toFixed(4)}</td>
                  <td className="px-1.5 py-0.5 text-right text-text-primary">{t.price.toFixed(2)}</td>
                  <td className="px-1.5 py-0.5 text-text-secondary">{t.venue}</td>
                  <td className="px-1.5 py-0.5 text-text-muted whitespace-nowrap">{aggressorLabel(t)}</td>
                  <td className="px-1.5 py-0.5 text-center">
                    {t.is_our_fill ? <span className="text-info font-semibold">FILL</span> : <span className="text-text-muted">&mdash;</span>}
                  </td>
                  <td className="px-1.5 py-0.5 text-right text-text-muted">&mdash;</td>
                  <td className="px-1.5 py-0.5">
                    {isXLarge ? (
                      <span className="text-sell font-bold">!! LARGE</span>
                    ) : isLarge ? (
                      <span className="text-warn">LARGE</span>
                    ) : null}
                  </td>
                </tr>
              );
            })}
            {rows.length === 0 && (
              <tr>
                <td colSpan={9} className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">
                  No trades yet
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <div className="panel-footer flex items-center justify-between">
        <span>{rows.length} trades {paused && <span className="text-warn">(paused)</span>}</span>
        <span>
          <span className="text-warn">LARGE</span> &gt; {LARGE_THRESHOLD} {base} &nbsp;
          <span className="text-sell font-bold">!! LARGE</span> &gt; {XLARGE_THRESHOLD} {base}
        </span>
      </div>
    </div>
  );
}
