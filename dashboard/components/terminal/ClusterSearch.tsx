/**
 * Cluster search (F2-11): bars of the last N days (recorded trades) whose
 * volume or |delta| is in the top X %, by candle direction and UTC hours.
 * The hits are listed here and marked on the footprint (same bar size).
 */
"use client";

import { useState } from "react";
import { searchClusters, useTmStore } from "@/lib/tmApi";
import { cn } from "@/lib/utils";

function when(t: number): string {
  return new Date(t).toISOString().slice(5, 16).replace("T", " ");
}

function fmt(v: number): string {
  const a = Math.abs(v);
  return a >= 1000 ? `${(v / 1000).toFixed(1)}k` : a >= 10 ? v.toFixed(0) : v.toFixed(2);
}

export function ClusterSearch() {
  const res = useTmStore((s) => s.clusters);
  const [p, setP] = useState({ bar: "5m", days: 1, metric: "volume", top: 5, dir: "any", fromH: 0, toH: 24 });
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const sel = "bg-bg-elevated border border-bg-border px-1";
  const run = async () => {
    setBusy(true);
    setErr(await searchClusters(p));
    setBusy(false);
  };
  const opt = (k: keyof typeof p, vals: (string | number)[], label: string) => (
    <select aria-label={label} className={sel} value={p[k]} onChange={(e) => setP({ ...p, [k]: typeof p[k] === "number" ? Number(e.target.value) : e.target.value })}>
      {vals.map((v) => (
        <option key={v} value={v}>
          {v}
        </option>
      ))}
    </select>
  );
  return (
    <div className="flex h-full flex-col text-[11px] font-mono text-text-muted">
      <div className="flex flex-wrap items-center gap-1 border-b border-bg-border px-2 py-1">
        <span className="font-ui uppercase tracking-wide">Clusters</span>
        {opt("bar", ["1m", "5m", "15m", "1h"], "Cluster bar")}
        {opt("days", [1, 2, 3, 5, 7], "Days")}
        <span>d</span>
        {opt("metric", ["volume", "delta"], "Metric")}
        <span>top</span>
        {opt("top", [1, 5, 10, 20], "Top percent")}
        <span>%</span>
        {opt("dir", ["any", "up", "down"], "Candle direction")}
        <span>UTC</span>
        {opt(
          "fromH",
          Array.from({ length: 24 }, (_, i) => i),
          "From hour",
        )}
        <span>-</span>
        {opt(
          "toH",
          Array.from({ length: 24 }, (_, i) => i + 1),
          "To hour",
        )}
        <button type="button" className="ml-1 rounded bg-bg-tertiary px-2 text-text-primary disabled:opacity-50" disabled={busy} onClick={() => void run()}>
          {busy ? "…" : "search"}
        </button>
        {res && (
          <span className="ml-auto">
            thr {fmt(res.threshold)} · {res.hits.length}/{res.scanned} bars
          </span>
        )}
      </div>
      {err && <div className="px-2 text-sell">{err}</div>}
      <div className="flex-1 overflow-auto">
        <table className="w-full">
          <tbody>
            {(res?.hits ?? []).map((h) => (
              <tr key={h.t} className={cn(h.c >= h.o ? "text-buy" : "text-sell")}>
                <td className="px-2 text-text-muted">{when(h.t)}</td>
                <td className="px-1 text-right">{h.o}</td>
                <td className="px-1 text-right">{h.c}</td>
                <td className="px-1 text-right text-text-primary">v {fmt(h.v)}</td>
                <td className="px-2 text-right">Δ {fmt(h.d)}</td>
              </tr>
            ))}
          </tbody>
        </table>
        {res && res.scanned === 0 && <div className="p-2">no recorded trades for this symbol (only recorded instruments have history)</div>}
      </div>
    </div>
  );
}
