/**
 * F2-13 position calculator (workspace widget `calc`): deposit, risk %, entry,
 * stop, target, taker fee -> size on the lot grid, loss at the stop and gain at
 * the target after fees, R:R, leverage. "Use size and stop" makes the calculated
 * size the order size (ladder clicks and hotkeys) until a preset key is pressed;
 * orders on the side of the calculation carry its stop (TERM-01). Levels
 * are shared with the chart tool (`PositionTool`): drag the lines on any chart
 * of the same symbol, or "pick on chart" and click entry, stop, target.
 */
"use client";

import { create } from "zustand";
import { currentInstrument, decimalsOf, useTmStore } from "@/lib/tmApi";
import { sizePosition, type CalcError, type CalcResult } from "@/lib/positionMath";
import { toTick, type CalcTicket } from "@/lib/tmStop";
import { cn } from "@/lib/utils";

const PREFS_KEY = "mm_tm_calc";

export type Level = "entry" | "sl" | "tp";

interface PosCalc {
  symbol: string | null;
  entry: number | null;
  sl: number | null;
  tp: number | null;
  riskPct: number;
  /** Taker fee, percent (0.05 = Binance USD-M retail). */
  feePct: number;
  /** null: account equity. */
  deposit: number | null;
  /** Chart pick mode: the next chart clicks set these levels in order. */
  picking: Level[];
  set: (p: Partial<PosCalc>) => void;
  setLevel: (symbol: string, l: Level, price: number) => void;
}

function prefs(): { riskPct: number; feePct: number } {
  try {
    const v = JSON.parse(window.localStorage.getItem(PREFS_KEY) ?? "{}") as { riskPct?: number; feePct?: number };
    return { riskPct: v.riskPct && v.riskPct > 0 ? v.riskPct : 1, feePct: v.feePct !== undefined && v.feePct >= 0 ? v.feePct : 0.05 };
  } catch {
    return { riskPct: 1, feePct: 0.05 };
  }
}

export const usePosCalc = create<PosCalc>((set, get) => ({
  symbol: null,
  entry: null,
  sl: null,
  tp: null,
  riskPct: 1,
  feePct: 0.05,
  deposit: null,
  picking: [],
  set: (p) => {
    set(p);
    if (p.riskPct !== undefined || p.feePct !== undefined) {
      try {
        const { riskPct, feePct } = get();
        window.localStorage.setItem(PREFS_KEY, JSON.stringify({ riskPct, feePct }));
      } catch {
        /* ignore */
      }
    }
  },
  setLevel: (symbol, l, price) =>
    set((s) => (s.symbol === symbol ? { [l]: price } : { symbol, entry: null, sl: null, tp: null, [l]: price })),
}));

let loaded = false;
function loadPrefs(): void {
  if (loaded || typeof window === "undefined") return;
  loaded = true;
  usePosCalc.setState(prefs());
}

/** Current sizing for the calculator's symbol; null when it has no levels or no instrument. */
export function calcResult(): { r: CalcResult | CalcError; dp: number } | null {
  const c = usePosCalc.getState();
  const tm = useTmStore.getState();
  const inst = tm.instruments.find((i) => i.symbol === c.symbol);
  if (!inst || c.entry === null || c.sl === null) return null;
  const deposit = c.deposit ?? tm.account?.equity ?? 0;
  const r = sizePosition({
    deposit,
    riskPct: c.riskPct,
    entry: c.entry,
    sl: c.sl,
    tp: c.tp,
    takerFee: c.feePct / 100,
    lot: inst.lot,
    contractSize: inst.contract_size,
    maxLeverage: inst.max_leverage,
  });
  return { r, dp: decimalsOf(inst.tick) };
}

/** The calculated size, side and stop as the ticket uses them; null when there is no valid result. */
function ticket(symbol: string): CalcTicket | null {
  const c = usePosCalc.getState();
  const inst = useTmStore.getState().instruments.find((i) => i.symbol === symbol);
  const r = c.symbol === symbol ? calcResult()?.r : null;
  if (!inst || c.sl === null || !r || typeof r === "string") return null;
  return { symbol, qty: r.qty, side: r.side, stop: toTick(c.sl, inst.tick) };
}

/** An applied size and stop follow the levels (never a stale size above the risk budget); invalid levels drop it.
 * Module level, so it holds with no calc widget mounted and while a chart line is dragged (R-08). */
function followSize(): void {
  const st = useTmStore.getState();
  const o = st.sizeOverride;
  if (!o || o.symbol !== st.symbol) return;
  const t = ticket(o.symbol);
  if (t && o.qty === t.qty && o.side === t.side && o.stop === t.stop) return;
  useTmStore.setState({ sizeOverride: t });
}
if (typeof window !== "undefined") {
  usePosCalc.subscribe(followSize);
  useTmStore.subscribe(followSize);
}

const ERR: Record<CalcError, string> = {
  inputs: "enter deposit, risk, entry and stop",
  stop: "stop equals entry",
  target: "target is on the stop side",
  size: "risk buys less than one lot",
};

function Num({ label, value, onChange, step }: { label: string; value: number | null; onChange: (v: number | null) => void; step?: string }) {
  return (
    <label className="grid grid-cols-[104px_minmax(0,1fr)] items-center gap-2">
      <span className="truncate text-text-muted">{label}</span>
      <input
        type="number"
        step={step ?? "any"}
        aria-label={label}
        value={value ?? ""}
        onChange={(e) => onChange(e.target.value === "" ? null : Number(e.target.value))}
        className="w-full min-w-0 rounded border border-bg-border bg-bg-primary px-1.5 py-0.5 text-right font-data text-text-primary"
      />
    </label>
  );
}

const usd = (v: number) => v.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 });

export function PositionCalc() {
  loadPrefs();
  const c = usePosCalc();
  const symbol = useTmStore((s) => s.symbol);
  const equity = useTmStore((s) => s.account?.equity ?? null);
  const last = useTmStore((s) => s.market?.last ?? null);
  useTmStore((s) => s.instruments); // re-render when the instruments arrive
  const own = c.symbol === symbol;
  const entry = own ? c.entry : null;
  const level = (l: Level) => (v: number | null) => (v === null ? c.set({ [l]: null }) : c.setLevel(symbol, l, v));
  const res = own ? calcResult() : null;
  const r = res?.r;
  const ok = r && typeof r !== "string" ? r : null;
  const inst = currentInstrument();

  const chip = "rounded border px-2 py-0.5";
  return (
    <div className="flex h-full flex-wrap content-start gap-x-6 gap-y-3 overflow-auto p-3 text-sm font-ui">
      {/* inputs: one column, two once the panel is wide */}
      <div className="flex min-w-[220px] max-w-[640px] flex-[1_1_220px] flex-col gap-1.5">
        {/* account terms, then levels: side by side when wide, stacked in this order when narrow */}
        <div className="flex flex-wrap gap-x-5 gap-y-1.5">
          <div className="flex min-w-[220px] max-w-[300px] flex-[1_1_220px] flex-col gap-1.5">
            <Num label={`Deposit${c.deposit === null ? " (eq.)" : ""}`} value={c.deposit ?? (equity === null ? null : Math.round(equity * 100) / 100)} onChange={(v) => c.set({ deposit: v })} />
            <Num label="Risk %" value={c.riskPct} onChange={(v) => c.set({ riskPct: v ?? 0 })} step="0.1" />
            <Num label="Taker fee %" value={c.feePct} onChange={(v) => c.set({ feePct: v ?? 0 })} step="0.01" />
          </div>
          <div className="flex min-w-[220px] max-w-[300px] flex-[1_1_220px] flex-col gap-1.5">
            <Num label="Entry" value={entry} onChange={level("entry")} step={inst?.tick} />
            <Num label="Stop" value={own ? c.sl : null} onChange={level("sl")} step={inst?.tick} />
            <Num label="Target" value={own ? c.tp : null} onChange={level("tp")} step={inst?.tick} />
          </div>
        </div>
        <div className="flex flex-wrap gap-1.5 pt-1">
          <button
            type="button"
            className={cn(chip, c.picking.length ? "border-accent text-text-primary" : "border-bg-border text-text-secondary hover:text-text-primary")}
            onClick={() => c.set({ picking: c.picking.length ? [] : ["entry", "sl", "tp"], symbol, ...(own ? {} : { entry: null, sl: null, tp: null }) })}
          >
            {c.picking.length ? `click ${c.picking[0]} on chart…` : "Pick on chart"}
          </button>
          <button type="button" disabled={last === null} className={cn(chip, "border-bg-border text-text-secondary hover:text-text-primary disabled:opacity-40")} onClick={() => last !== null && c.setLevel(symbol, "entry", last)}>
            Entry = last
          </button>
          <button type="button" className={cn(chip, "border-bg-border text-text-secondary hover:text-text-primary")} onClick={() => c.set({ symbol: null, entry: null, sl: null, tp: null, picking: [] })}>
            Clear
          </button>
        </div>
      </div>
      {/* result + apply */}
      <div className="flex min-w-[220px] max-w-[420px] flex-[1_1_220px] flex-col gap-2">
        {r && typeof r === "string" && <div className="text-warn">{ERR[r]}</div>}
        {!r && <div className="text-text-muted">Set entry and stop (type, “Entry = last”, or pick on a chart) to size the position.</div>}
        {ok && (
          <div className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-0.5 font-data">
            <span className="text-text-muted">Side</span>
            <span className={ok.side === "BUY" ? "text-buy" : "text-sell"}>{ok.side === "BUY" ? "LONG" : "SHORT"}</span>
            <span className="text-text-muted">Size</span>
            <span className="truncate">
              {ok.qty} · {ok.coin.toPrecision(6).replace(/\.?0+$/, "")} {inst?.base} · {usd(ok.notional)} USDT
            </span>
            <span className="text-text-muted">Loss at stop</span>
            <span className="text-sell">−{usd(ok.lossAtSl)} (budget {usd(ok.risk)})</span>
            <span className="text-text-muted">Gain at target</span>
            <span className="text-buy">{ok.gainAtTp === null ? "–" : `+${usd(ok.gainAtTp)}`}</span>
            <span className="text-text-muted">R:R</span>
            <span>{ok.rr === null ? "–" : ok.rr.toFixed(2)}</span>
            <span className="text-text-muted">Leverage</span>
            <span className={ok.leverageOk ? "" : "text-sell"}>
              {ok.leverage.toFixed(2)}x{ok.leverageOk ? "" : ` > max ${inst?.max_leverage}x`}
            </span>
          </div>
        )}
        <button
          type="button"
          disabled={!ok}
          className="rounded border border-info px-3 py-1 text-info hover:bg-info/10 disabled:cursor-not-allowed disabled:opacity-40"
          onClick={() => ok && useTmStore.setState({ sizeOverride: ticket(symbol) })}
        >
          Use size{ok ? ` ${ok.qty}` : ""} and stop
        </button>
      </div>
    </div>
  );
}
