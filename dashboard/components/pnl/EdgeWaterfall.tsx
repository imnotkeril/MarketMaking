/**
 * P&L waterfall from the F-05 attribution endpoint:
 * Edge (spread at quote) / Adverse selection (5 s markout) / Inventory / Fees / Net.
 * USD or bps of traded notional; window 1h / 24h / 7d; coverage shown below.
 */
"use client";

import { useState } from "react";
import { cn, fmtBps, fmtUsd } from "@/lib/utils";
import { EmptyState } from "@/components/ui/EmptyState";
import { useAttribution, WINDOWS, type Window } from "@/lib/markoutApi";
import type { Attribution } from "@/types";

type Unit = "usd" | "bps";

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  label,
}: {
  value: T;
  options: { v: T; text: string }[];
  onChange: (v: T) => void;
  label: string;
}) {
  return (
    <div role="group" aria-label={label} className="flex overflow-hidden rounded-sm border border-bg-border">
      {options.map((o) => (
        <button
          key={o.v}
          type="button"
          aria-pressed={value === o.v}
          onClick={() => onChange(o.v)}
          className={cn(
            "px-2 py-0.5 font-data text-[11px] transition-colors",
            value === o.v ? "bg-bg-tertiary text-text-primary" : "text-text-muted hover:text-text-secondary",
          )}
        >
          {o.text}
        </button>
      ))}
    </div>
  );
}

export const WINDOW_OPTIONS = WINDOWS.map((w) => ({ v: w, text: w }));

function rowsOf(a: Attribution, unit: Unit) {
  const pick = (usd: number, bps: number | null) => (unit === "usd" ? usd : bps);
  return [
    { label: "Edge", hint: "spread at quote", v: pick(a.edge_usd, a.edge_bps) },
    { label: "Adverse sel.", hint: "5 s markout", v: pick(a.adverse_usd, a.adverse_bps) },
    { label: "Inventory", hint: "inventory revaluation", v: pick(a.inventory_usd, a.inventory_bps) },
    { label: "Fees", hint: "paid fees (negative)", v: pick(a.fees_usd, a.fees_bps) },
  ];
}

export function EdgeWaterfall() {
  const [win, setWin] = useState<Window>("24h");
  const [unit, setUnit] = useState<Unit>("usd");
  const { data: a, loading } = useAttribution(win);
  const fmt = (v: number | null) => (v === null ? "-" : unit === "usd" ? fmtUsd(v) : fmtBps(v));

  let body: React.ReactNode;
  if (!a) {
    body = <EmptyState label={loading ? "Loading attribution…" : "Attribution unavailable (no history DB or request failed)"} />;
  } else if (a.fills === 0) {
    body = <EmptyState label={`No fills in the last ${win}`} />;
  } else {
    const rows = rowsOf(a, unit);
    const net = unit === "usd" ? a.net_usd : a.net_bps;
    const maxAbs = Math.max(1e-9, ...rows.map((r) => Math.abs(r.v ?? 0)), Math.abs(net ?? 0));
    const bar = (v: number | null, tone: string) => {
      const w = !v ? 0 : Math.max(2, (Math.abs(v) / maxAbs) * 50);
      return (
        <div className="relative h-4 flex-1">
          <div className="absolute bottom-0 left-1/2 top-0 w-px bg-bg-border" />
          {!!v && (
            <div
              className={cn("absolute bottom-0 top-0 rounded-sm", tone)}
              style={v > 0 ? { left: "50%", width: `${w}%` } : { right: "50%", width: `${w}%` }}
            />
          )}
        </div>
      );
    };
    const tone = (v: number | null) => (v === null ? "text-text-muted" : v > 0 ? "text-buy" : v < 0 ? "text-sell" : "text-text-secondary");
    body = (
      <>
        {rows.map((r) => (
          <div key={r.label} className="flex items-center gap-2">
            <span className="w-24 shrink-0 text-text-secondary" title={r.hint}>{r.label}</span>
            {bar(r.v, (r.v ?? 0) >= 0 ? "bg-buy/60" : "bg-sell/60")}
            <span className={cn("w-24 shrink-0 text-right", tone(r.v))}>{fmt(r.v)}</span>
          </div>
        ))}
        <div className="mt-1 flex items-center gap-2 border-t border-bg-border pt-2">
          <span className="w-24 shrink-0 font-semibold text-text-primary">NET P&amp;L</span>
          {bar(net, "bg-info/60")}
          <span className={cn("w-24 shrink-0 text-right font-semibold", tone(net))}>{fmt(net)}</span>
        </div>
        <div className="mt-1 flex flex-col gap-0.5 text-[11px] text-text-muted">
          <span>
            edge known for {a.fills_with_edge.toLocaleString()} of {a.fills.toLocaleString()} fills · adverse (5 s markout) for{" "}
            {a.fills_with_markout.toLocaleString()} of {a.fills.toLocaleString()}
          </span>
          <span>
            traded ${Math.round(a.notional_usd).toLocaleString()} · net source: {a.net_source}
            {a.fills_with_edge < a.fills && " · older fills lack mid data"}
          </span>
        </div>
      </>
    );
  }

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">P&amp;L Waterfall</h3>
        <div className="flex items-center gap-2">
          <Segmented label="Unit" value={unit} onChange={setUnit} options={[{ v: "usd", text: "USD" }, { v: "bps", text: "bps" }]} />
          <Segmented label="Window" value={win} onChange={setWin} options={WINDOW_OPTIONS} />
        </div>
      </div>
      <div className="panel-body flex flex-col justify-center gap-2 overflow-auto p-3 font-data text-xs">{body}</div>
    </div>
  );
}
