/**
 * TERM-05 density screener (workspace widget `screener`): large resting orders
 * over many symbols, from `GET /api/tm/scan`. Asked only while the widget is on
 * a visible page. A click on a row opens its symbol in the terminal. Rows with a
 * stale book, and all rows when the terminal does not answer, are marked.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { decimalsOf, loadScan, useTmStore } from "@/lib/tmApi";
import { ageText, holdOrder, scanFilter, scanKey, scanRows, scanState, usdText, type ScanFilter, type ScanSort } from "@/lib/tmScan";
import { cn } from "@/lib/utils";
import type { TmScan } from "@/types";

const REFRESH_MS = 2_000;
const FILTER_KEY = "mm_tm_scan_filter";
const COLUMNS: [ScanSort | null, string, string][] = [
  ["symbol", "Symbol", "Click a row to open its symbol"],
  [null, "Price", "Green: bid, red: ask"],
  ["dist_pct", "Dist", "Distance to the mid, %"],
  ["usd", "Size $", "Resting size in USD; of an eaten or pulled row: how much went"],
  ["ratio", "× row", "Size over the median row of the same book"],
  ["age_s", "Stands", "Since the screener first saw it; the order itself may be older"],
  ["touches", "Touch", "Times the price traded into it"],
  [null, "State", "stands; eaten: trades took it; pulled: it went without trades; stale: no book from the venue"],
];
const FIELDS: [keyof ScanFilter, string, string, string][] = [
  ["usd", "size ≥", "$", "w-20"],
  ["dist", "within", "%", "w-14"],
  ["age", "stands ≥", "s", "w-14"],
];

function readFilter(): ScanFilter {
  try {
    return scanFilter(JSON.parse(window.localStorage.getItem(FILTER_KEY) ?? "null"));
  } catch {
    return scanFilter(null);
  }
}

export function DensityScreener() {
  const symbol = useTmStore((s) => s.symbol);
  const setSymbol = useTmStore((s) => s.setSymbol);
  const instruments = useTmStore((s) => s.instruments);
  const [scan, setScan] = useState<TmScan | null>(null);
  const [answering, setAnswering] = useState(true);
  const [filter, setFilter] = useState<ScanFilter>(readFilter);
  const [sort, setSort] = useState<ScanSort>("usd");
  const [hover, setHover] = useState(false);
  const order = useRef<string[]>([]);

  useEffect(() => {
    let alive = true;
    let busy = false;
    const load = async () => {
      if (busy || document.hidden) return;
      busy = true;
      const d = await loadScan();
      busy = false;
      if (!alive) return;
      if (d) setScan(d);
      setAnswering(d !== null);
    };
    void load();
    const t = window.setInterval(() => void load(), REFRESH_MS);
    // A page that was hidden shows old rows: mark them until the next answer.
    const back = () => {
      if (document.hidden) setAnswering(false);
      else void load();
    };
    document.addEventListener("visibilitychange", back);
    return () => {
      alive = false;
      window.clearInterval(t);
      document.removeEventListener("visibilitychange", back);
    };
  }, []);

  const change = (k: keyof ScanFilter, v: string) => {
    const next = scanFilter({ ...filter, [k]: Number(v) });
    setFilter(next);
    try {
      window.localStorage.setItem(FILTER_KEY, JSON.stringify(next));
    } catch {
      /* ignore */
    }
  };

  if (!scan) return <div className="p-3 text-sm text-text-muted">{answering ? "Loading…" : "No density screener from the terminal (unreachable, or older than this page)."}</div>;
  if (!scan.enabled)
    return (
      <div className="p-3 text-sm text-text-muted">
        The density screener is off. Set <span className="font-data">scan.max_symbols</span> in config/terminal.yaml and restart the terminal.
      </div>
    );

  const sorted = scanRows(scan.rows, filter, sort);
  const rows = hover ? holdOrder(sorted, order.current) : sorted;
  order.current = rows.map(scanKey);
  const price = (s: string, p: number) => {
    const tick = instruments.find((i) => i.symbol === s)?.tick;
    return tick ? p.toFixed(decimalsOf(tick)) : String(p);
  };
  return (
    <div className="flex h-full flex-col font-ui text-xs">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-bg-border px-2 py-1 text-text-muted">
        {FIELDS.map(([k, label, unit, width]) => (
          <label key={k} className="flex items-center gap-1">
            {label}
            <input
              aria-label={`Filter: ${label} ${unit}`}
              type="number"
              min="0"
              step="any"
              value={filter[k]}
              title={k === "dist" ? "0 = any distance" : undefined}
              onChange={(e) => change(k, e.target.value)}
              className={cn("min-w-0 rounded border border-bg-border bg-bg-primary px-1.5 py-0.5 font-data text-text-primary", width)}
            />
            {unit}
          </label>
        ))}
        <span
          className={cn("ml-auto", scan.fresh < scan.symbols && "text-warn")}
          title={`Symbols with a fresh book, of those scanned. The server lists rows from ${scan.min_ratio}× the median row and ${usdText(scan.min_usd)} USD. It sees the nearest 20 levels, and the full book of symbols that are open in the terminal.`}
        >
          {scan.fresh}/{scan.symbols} books
        </span>
      </div>
      {!answering && <div className="px-2 py-0.5 text-sell">No answer from the terminal: these rows are old.</div>}
      {scan.error && <div className="px-2 py-0.5 text-warn">{scan.error}</div>}
      <div className="flex-1 overflow-auto" onMouseEnter={() => setHover(true)} onMouseLeave={() => setHover(false)}>
        <table className="w-full whitespace-nowrap font-data tabular-nums">
          <thead className="sticky top-0 bg-bg-secondary text-text-muted">
            <tr>
              {COLUMNS.map(([k, label, hint], i) => (
                <th key={label} title={hint} aria-sort={k !== null && k === sort ? (k === "symbol" || k === "dist_pct" ? "ascending" : "descending") : undefined} className={cn("px-1.5 py-0.5 font-normal", i === 0 ? "text-left" : "text-right")}>
                  {k === null ? (
                    label
                  ) : (
                    <button type="button" onMouseDown={(e) => e.preventDefault()} onClick={() => setSort(k)} className={cn("hover:text-text-primary", k === sort && "text-text-primary underline")}>
                      {label}
                    </button>
                  )}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => {
              const st = scanState(r, answering);
              return (
                <tr
                  key={scanKey(r)}
                  data-scan={st.current ? "current" : "old"}
                  onClick={() => r.symbol !== symbol && setSymbol(r.symbol)}
                  title={`Open ${r.symbol}${r.deep ? " (full book)" : ""}`}
                  className={cn("cursor-pointer border-b border-bg-border hover:bg-bg-tertiary", !st.current && "opacity-50", r.symbol === symbol && "bg-bg-elevated")}
                >
                  <td className="px-1.5 text-left text-text-primary">
                    <button type="button" onMouseDown={(e) => e.preventDefault()} aria-label={`Open ${r.symbol}`}>
                      {r.symbol}
                    </button>
                  </td>
                  <td className={cn("px-1.5 text-right", r.bid ? "text-buy" : "text-sell", !st.current && "line-through")}>{price(r.symbol, r.price)}</td>
                  <td className="px-1.5 text-right">{r.dist_pct.toFixed(2)}%</td>
                  <td className="px-1.5 text-right text-text-primary">{usdText(r.usd)}</td>
                  <td className="px-1.5 text-right">{r.ratio.toFixed(r.ratio < 10 ? 1 : 0)}</td>
                  <td className="px-1.5 text-right">{ageText(r.age_s)}</td>
                  <td className="px-1.5 text-right">{r.touches}</td>
                  <td className={cn("px-1.5 text-right", st.current ? "text-text-muted" : "text-warn")}>{st.text}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {rows.length === 0 && <div className="p-3 text-text-muted">{scan.rows.length === 0 ? "No large orders in view." : `None of ${scan.rows.length} rows passes the filter.`}</div>}
        {scan.hidden > 0 && <div className="px-2 py-1 text-warn">{scan.hidden} more rows were left out: raise scan.min_usd.</div>}
      </div>
    </div>
  );
}
