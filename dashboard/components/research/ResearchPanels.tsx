/**
 * S4 Research page panels: the signal-IC heatmap (`signal_ic`) and a generic
 * renderer for tools that publish `{ title, summary, tables }`.
 */
"use client";

import { useMemo, useState } from "react";
import { EmptyState } from "@/components/ui/EmptyState";
import { useResearch, type ResearchPayload } from "@/lib/researchApi";
import { cn } from "@/lib/utils";

interface IcRow {
  symbol: string;
  venue: string;
  signal: string;
  horizon_s: number;
  ic_oos: number | null;
  rank_ic_oos: number | null;
  r2_oos: number | null;
  hit_oos: number | null;
  capture_bps: number | null;
  abs_move_bps: number | null;
  n_eff_oos: number | null;
  significant: boolean | null;
}

interface IcPayload {
  from: string;
  to: string;
  split: number;
  horizons_s: number[];
  rows: IcRow[];
}

type Metric = "ic_oos" | "rank_ic_oos" | "r2_oos" | "hit_oos" | "capture_bps";
const METRICS: { key: Metric; label: string }[] = [
  { key: "ic_oos", label: "IC (OOS)" },
  { key: "rank_ic_oos", label: "Rank IC" },
  { key: "r2_oos", label: "R² OOS" },
  { key: "hit_oos", label: "Hit rate" },
  { key: "capture_bps", label: "Capture bps" },
];

function fmt(metric: Metric, v: number | null): string {
  if (v === null || !Number.isFinite(v)) return "–";
  if (metric === "r2_oos") return `${(v * 100).toFixed(2)}%`;
  if (metric === "hit_oos") return `${(v * 100).toFixed(1)}%`;
  if (metric === "capture_bps") return v.toFixed(2);
  return v.toFixed(3);
}

/** Signed strength in [-1, 1] for the cell colour. */
function strength(metric: Metric, v: number | null): number {
  if (v === null || !Number.isFinite(v)) return 0;
  const scaled = metric === "hit_oos" ? (v - 0.5) * 4 : metric === "r2_oos" ? v * 20 : metric === "capture_bps" ? v / 2 : v * 3;
  return Math.max(-1, Math.min(1, scaled));
}

function Select<T extends string>({ value, options, onChange }: { value: T; options: readonly T[] | T[]; onChange: (v: T) => void }) {
  return (
    <select
      value={value}
      onChange={(e) => onChange(e.target.value as T)}
      className="bg-bg-secondary border border-bg-border rounded-sm px-1.5 py-0.5 font-data text-xs text-text-primary"
    >
      {options.map((o) => (
        <option key={o} value={o}>
          {o}
        </option>
      ))}
    </select>
  );
}

export function SignalIcPanel() {
  const { data, loading } = useResearch<IcPayload>("signal_ic");
  const rows = useMemo(() => data?.payload.rows ?? [], [data]);
  const symbols = useMemo(() => Array.from(new Set(rows.map((r) => r.symbol))), [rows]);
  const venues = useMemo(() => Array.from(new Set(rows.map((r) => r.venue))), [rows]);
  const [symbol, setSymbol] = useState<string>("");
  const [venue, setVenue] = useState<string>("");
  const [metric, setMetric] = useState<Metric>("ic_oos");
  const sym = symbol || symbols[0] || "";
  const ven = venue || venues[0] || "";
  const horizons = data?.payload.horizons_s ?? [];
  const sel = rows.filter((r) => r.symbol === sym && r.venue === ven);
  const signals = Array.from(new Set(sel.map((r) => r.signal)));

  if (!data) return <EmptyState label={loading ? "Loading…" : "No signal_ic result yet: run research/s4_signals/signal_ic.py"} />;
  return (
    <div className="flex flex-col gap-2 p-2 h-full overflow-auto">
      <div className="flex flex-wrap items-center gap-2 font-ui text-xs text-text-secondary">
        <Select value={sym} options={symbols} onChange={setSymbol} />
        <Select value={ven} options={venues} onChange={setVenue} />
        <Select value={metric} options={METRICS.map((m) => m.key)} onChange={setMetric} />
        <span className="text-text-muted">
          {data.payload.from.slice(0, 10)} .. {data.payload.to.slice(0, 10)} · OOS = last {Math.round((1 - data.payload.split) * 100)}% ·
          published {data.created_at.slice(0, 16).replace("T", " ")}Z
        </span>
      </div>
      <table className="font-data text-xs border-collapse">
        <thead>
          <tr className="text-text-muted">
            <th className="text-left px-2 py-1 font-normal">signal</th>
            {horizons.map((h) => (
              <th key={h} className="text-right px-2 py-1 font-normal">
                {h} s
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {signals.map((s) => (
            <tr key={s} className="border-t border-bg-border">
              <td className={cn("px-2 py-1 text-text-secondary", s === "combined" && "text-text-primary")}>{s}</td>
              {horizons.map((h) => {
                const r = sel.find((x) => x.signal === s && x.horizon_s === h);
                const v = r ? r[metric] : null;
                const k = strength(metric, v);
                const bg = k >= 0 ? `rgba(61, 220, 132, ${Math.abs(k) * 0.45})` : `rgba(255, 92, 92, ${Math.abs(k) * 0.45})`;
                return (
                  <td
                    key={h}
                    className={cn("text-right px-2 py-1 tabular-nums", r && r.significant === false && "text-text-muted")}
                    style={{ background: bg }}
                    title={r ? `n_eff ${r.n_eff_oos ?? "?"} · |move| ${r.abs_move_bps?.toFixed(2) ?? "?"} bps` : undefined}
                  >
                    {fmt(metric, v)}
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
      <p className="font-ui text-[11px] text-text-muted">
        Grey = |IC| inside the noise band 2/√n_eff. Capture = mean forward return when trading the sign of the forecast
        (before spread and fees); compare with the half-spread + fee.
      </p>
    </div>
  );
}

export function GenericResearchPanel({ kind, hint }: { kind: string; hint: string }) {
  const { data, loading } = useResearch<ResearchPayload>(kind);
  if (!data) return <EmptyState label={loading ? "Loading…" : hint} />;
  const p = data.payload;
  return (
    <div className="flex flex-col gap-3 p-2 h-full overflow-auto">
      <div className="font-ui text-xs text-text-muted">
        {p.title ?? kind} · published {data.created_at.slice(0, 16).replace("T", " ")}Z
      </div>
      {p.summary && (
        <ul className="list-disc pl-5 font-ui text-xs text-text-secondary space-y-0.5">
          {p.summary.map((s) => (
            <li key={s}>{s}</li>
          ))}
        </ul>
      )}
      {(p.tables ?? []).map((t) => (
        <div key={t.title} className="flex flex-col gap-1">
          <div className="font-ui text-xs text-text-primary">{t.title}</div>
          <table className="font-data text-xs border-collapse">
            <thead>
              <tr className="text-text-muted">
                {t.columns.map((c, i) => (
                  <th key={c} className={cn("px-2 py-1 font-normal", i === 0 ? "text-left" : "text-right")}>
                    {c}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {t.rows.map((row, ri) => (
                <tr key={ri} className="border-t border-bg-border">
                  {row.map((cell, ci) => (
                    <td key={ci} className={cn("px-2 py-1 tabular-nums", ci === 0 ? "text-left text-text-secondary" : "text-right")}>
                      {cell === null ? "–" : typeof cell === "number" ? Number(cell.toPrecision(6)).toLocaleString("en-US") : cell}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
          {t.note && <p className="font-ui text-[11px] text-text-muted">{t.note}</p>}
        </div>
      ))}
    </div>
  );
}
