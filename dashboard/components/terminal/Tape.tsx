/**
 * Tape (F2-04, filters F2-10): prints of the ladder symbol, newest first.
 * Filters: minimum size in coin or USDT, aggregation of one taker order's
 * prints (same ms + side), big-print highlight threshold; liquidations always
 * shown (orange). Header: tape speed (prints/s, USDT/s over 10 s) and a
 * 60-second USDT/s sparkline. Settings persist in localStorage.
 */
"use client";

import { useEffect, useMemo, useState } from "react";
import { aggregate, filterRows, speed } from "@/lib/tape";
import { decimalsOf, useTmStore } from "@/lib/tmApi";
import { cn } from "@/lib/utils";

const KEY = "mm_tm_tape";
const SHOW = 200;

interface TapeCfg {
  min: number;
  unit: "coin" | "usdt";
  agg: boolean;
  big: number;
}

const DEFAULT: TapeCfg = { min: 0, unit: "usdt", agg: true, big: 50_000 };

function hhmmss(ms: number): string {
  const d = new Date(ms);
  return d.toISOString().slice(11, 19);
}

function k(v: number): string {
  return v >= 1e6 ? `${(v / 1e6).toFixed(1)}M` : v >= 1000 ? `${(v / 1000).toFixed(1)}k` : v.toFixed(0);
}

function Sparkline({ values }: { values: number[] }) {
  const max = Math.max(1, ...values);
  const pts = values.map((v, i) => `${(i / Math.max(1, values.length - 1)) * 100},${20 - (v / max) * 18}`).join(" ");
  return (
    <svg viewBox="0 0 100 20" preserveAspectRatio="none" className="h-4 w-24" aria-label="Tape speed, last 60 s">
      <polyline points={pts} fill="none" stroke="#60a5fa" strokeWidth="1.2" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

export function Tape() {
  const tape = useTmStore((s) => s.tape);
  const inst = useTmStore((s) => s.instruments.find((i) => i.symbol === s.symbol));
  const [cfg, setCfg] = useState<TapeCfg>(DEFAULT);
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    try {
      const raw = window.localStorage.getItem(KEY);
      if (raw) setCfg({ ...DEFAULT, ...(JSON.parse(raw) as Partial<TapeCfg>) });
    } catch {
      /* default */
    }
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);
  const save = (c: TapeCfg) => {
    setCfg(c);
    try {
      window.localStorage.setItem(KEY, JSON.stringify(c));
    } catch {
      /* ignore */
    }
  };
  const d = inst ? decimalsOf(inst.tick) : 2;
  const cs = inst?.contract_size ?? 1;
  const rows = useMemo(() => filterRows(aggregate(tape, cfg.agg, cs), cfg.min, cfg.unit).slice(0, SHOW), [tape, cfg, cs]);
  // Speed against the newest print time when the clock runs ahead of the feed.
  const sp = useMemo(() => speed(tape, Math.max(now, tape[0]?.ts ?? 0), 60, cs), [tape, now, cs]);
  const input = "bg-bg-elevated border border-bg-border px-1 w-16 font-data";
  return (
    <div className="flex h-full flex-col text-xs">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-bg-border px-1.5 py-1 font-data text-text-muted">
        <label className="flex items-center gap-1">
          min
          <input aria-label="Minimum print size" type="number" min={0} step="any" className={input} value={cfg.min} onChange={(e) => save({ ...cfg, min: Math.max(0, Number(e.target.value) || 0) })} />
        </label>
        <select aria-label="Size unit" className="bg-bg-elevated border border-bg-border" value={cfg.unit} onChange={(e) => save({ ...cfg, unit: e.target.value as TapeCfg["unit"] })}>
          <option value="usdt">USDT</option>
          <option value="coin">coin</option>
        </select>
        <label className="flex items-center gap-1">
          <input type="checkbox" checked={cfg.agg} onChange={(e) => save({ ...cfg, agg: e.target.checked })} />
          agg
        </label>
        <label className="flex items-center gap-1">
          big
          <input aria-label="Big print USDT" type="number" min={0} step="any" className={input} value={cfg.big} onChange={(e) => save({ ...cfg, big: Math.max(0, Number(e.target.value) || 0) })} />
        </label>
        <span className="ml-auto flex items-center gap-1" title="prints/s and USDT/s over 10 s">
          {sp.pps.toFixed(1)}/s · {k(sp.ups)}$/s
          <Sparkline values={sp.buckets} />
        </span>
      </div>
      <div className="flex-1 overflow-auto font-data" aria-label="Tape">
        <table className="w-full">
          <thead className="sticky top-0 bg-bg-secondary text-text-muted">
            <tr>
              <th className="text-left px-1.5 font-normal">time</th>
              <th className="text-right px-1.5 font-normal">price</th>
              <th className="text-right px-1.5 font-normal">size</th>
              <th className="text-right px-1.5 font-normal">USDT</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((t, i) => (
              <tr
                key={`${t.ts}-${i}`}
                className={cn(
                  t.liq ? "text-warn bg-[rgba(251,191,36,0.10)]" : t.side === "BUY" ? "text-buy" : "text-sell",
                  !t.liq && cfg.big > 0 && t.usd >= cfg.big && "font-bold bg-bg-tertiary",
                )}
              >
                <td className="px-1.5 text-text-muted">{hhmmss(t.ts)}</td>
                <td className="px-1.5 text-right">{t.price.toFixed(d)}</td>
                <td className="px-1.5 text-right">
                  {t.liq ? "LIQ " : ""}
                  {Number(t.qty.toPrecision(8))}
                  {t.n > 1 ? <span className="text-text-muted"> ×{t.n}</span> : null}
                </td>
                <td className="px-1.5 text-right">{k(t.usd)}</td>
              </tr>
            ))}
          </tbody>
        </table>
        {rows.length === 0 && <div className="p-2 text-text-muted">{tape.length ? "no prints above the filter" : "waiting for prints…"}</div>}
      </div>
    </div>
  );
}
