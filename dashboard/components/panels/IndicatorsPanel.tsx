/**
 * Indicators — one composite widget hosting ALL indicator-type views (lines /
 * histograms / derived metrics), with its own on/off menu. Anything that is an
 * indicator rather than a full chart or data panel lives here. Two kinds of
 * entry:
 *   - "mini": a single-value sampler rendered as a compact baseline/line
 *     (registry in lib/indicators).
 *   - "panel": an existing full indicator component embedded at a fixed height
 *     (Cumulative Delta, Open Interest, CVD multi-exchange, etc.).
 * Enabled set persists to localStorage. Real charts (Print/Price/Heatmap/Phase)
 * and data panels (quotes, fills, regime…) stay as their own grid widgets.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { BaselineSeries, LineSeries, createChart, type IChartApi, type ISeriesApi, type SeriesType, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { INDICATORS, INDICATOR_MAP, type IndicatorDef } from "@/lib/indicators";
import { useSignalStore } from "@/stores/signalStore";
import { cn } from "@/lib/utils";

import { CumulativeDelta } from "@/components/panels/CumulativeDelta";
import { TradeHistogram } from "@/components/panels/TradeHistogram";
import { Volatility } from "@/components/panels/Volatility";
import { FundingBasis } from "@/components/panels/FundingBasis";
import { OpenInterest } from "@/components/panels/OpenInterest";
import { Liquidations } from "@/components/panels/Liquidations";
import { PrintHistogram } from "@/components/panels/PrintHistogram";
import { AnomalyDots } from "@/components/panels/AnomalyDots";
import { MarkIndexLast } from "@/components/panels/MarkIndexLast";
import { NetOi } from "@/components/panels/NetOi";
import { CvdMultiExchange } from "@/components/panels/CvdMultiExchange";
import { SpotPremium } from "@/components/panels/SpotPremium";
import { QueuePosition } from "@/components/panels/QueuePosition";
import { QuoteLife } from "@/components/panels/QuoteLife";

const STORAGE_KEY = "mm-indicators-enabled-v2";
const DEFAULT_ENABLED = ["obi", "tradesign", "cumulative-delta", "cvd-multi"];

type Entry =
  | { key: string; title: string; kind: "mini"; def: IndicatorDef; h: number }
  | { key: string; title: string; kind: "panel"; Comp: React.ComponentType; h: number };

// mini samplers (the 9 single-value indicators)
const MINI: Entry[] = INDICATORS.map((def) => ({ key: def.key, title: def.title, kind: "mini" as const, def, h: 112 }));

// embedded full indicator components
const PANELS: Entry[] = [
  { key: "cumulative-delta", title: "Cumulative Delta", kind: "panel", Comp: CumulativeDelta, h: 220 },
  { key: "aggressor-flow", title: "Aggressor Flow", kind: "panel", Comp: TradeHistogram, h: 220 },
  { key: "volatility", title: "Volatility", kind: "panel", Comp: Volatility, h: 240 },
  { key: "funding-basis", title: "Funding + Basis", kind: "panel", Comp: FundingBasis, h: 220 },
  { key: "open-interest", title: "Open Interest", kind: "panel", Comp: OpenInterest, h: 220 },
  { key: "net-oi", title: "Net OI (long/short)", kind: "panel", Comp: NetOi, h: 220 },
  { key: "mark-index-last", title: "Mark / Index / Last", kind: "panel", Comp: MarkIndexLast, h: 220 },
  { key: "spot-premium", title: "Spot Premium", kind: "panel", Comp: SpotPremium, h: 220 },
  { key: "cvd-multi", title: "CVD Multi-Exchange", kind: "panel", Comp: CvdMultiExchange, h: 220 },
  { key: "liquidations", title: "Liquidations", kind: "panel", Comp: Liquidations, h: 220 },
  { key: "large-prints", title: "Large Prints", kind: "panel", Comp: PrintHistogram, h: 220 },
  { key: "queue-position", title: "Queue Position", kind: "panel", Comp: QueuePosition, h: 220 },
  { key: "quote-life", title: "Quote Life / Fill Rate", kind: "panel", Comp: QuoteLife, h: 220 },
  { key: "anomaly-dots", title: "Anomaly Dots", kind: "panel", Comp: AnomalyDots, h: 260 },
];

const ALL: Entry[] = [...MINI, ...PANELS];
const ENTRY_MAP: Record<string, Entry> = Object.fromEntries(ALL.map((e) => [e.key, e]));

function isValidKey(k: string): boolean {
  return !!INDICATOR_MAP[k] || !!ENTRY_MAP[k];
}

function loadEnabled(): string[] {
  if (typeof window === "undefined") return DEFAULT_ENABLED;
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (raw) {
      const arr = JSON.parse(raw);
      if (Array.isArray(arr)) return arr.filter(isValidKey);
    }
  } catch {
    /* ignore */
  }
  return DEFAULT_ENABLED;
}

export function IndicatorsPanel() {
  const [enabled, setEnabled] = useState<string[]>(DEFAULT_ENABLED);
  const [menuOpen, setMenuOpen] = useState(false);

  useEffect(() => setEnabled(loadEnabled()), []);

  const toggle = (key: string) => {
    setEnabled((prev) => {
      const next = prev.includes(key) ? prev.filter((k) => k !== key) : [...prev, key];
      try {
        window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
      } catch {
        /* ignore */
      }
      return next;
    });
  };

  const active = enabled.map((k) => ENTRY_MAP[k]).filter(Boolean);

  return (
    <div className="panel">
      <div className="panel-header relative">
        <h3 className="panel-title">Indicators</h3>
        <button onClick={() => setMenuOpen((o) => !o)} className="font-data text-xs px-1.5 py-0.5 rounded-sm border border-bg-border text-text-secondary hover:text-text-primary">
          + Indicators ({active.length}/{ALL.length})
        </button>
        {menuOpen && (
          <>
            <div className="fixed inset-0 z-30" onClick={() => setMenuOpen(false)} />
            <div className="absolute right-0 top-full z-40 mt-1 max-h-96 w-60 overflow-auto rounded-sm border border-bg-border bg-bg-secondary p-1 shadow-2xl">
              <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-text-muted">Lines</div>
              {MINI.map((e) => <MenuItem key={e.key} e={e} on={enabled.includes(e.key)} toggle={toggle} />)}
              <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-text-muted border-t border-bg-border mt-1">Panels</div>
              {PANELS.map((e) => <MenuItem key={e.key} e={e} on={enabled.includes(e.key)} toggle={toggle} />)}
            </div>
          </>
        )}
      </div>
      <div className="panel-body p-0 overflow-auto">
        {active.length === 0 ? (
          <div className="flex h-full items-center justify-center text-text-muted font-ui text-sm">Enable indicators from the menu →</div>
        ) : (
          active.map((e) =>
            e.kind === "mini" ? (
              <MiniIndicator key={e.key} def={e.def} onRemove={() => toggle(e.key)} />
            ) : (
              <div key={e.key} className="relative border-b border-bg-border group" style={{ height: e.h }}>
                <button onClick={() => toggle(e.key)} title="Remove" className="absolute right-1 top-1 z-30 w-4 h-4 flex items-center justify-center rounded-sm border border-bg-border bg-bg-tertiary/90 text-text-muted opacity-0 group-hover:opacity-100 hover:text-sell hover:border-sell transition">×</button>
                <e.Comp />
              </div>
            ),
          )
        )}
      </div>
    </div>
  );
}

function MenuItem({ e, on, toggle }: { e: Entry; on: boolean; toggle: (k: string) => void }) {
  return (
    <label className="flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 font-ui text-xs text-text-secondary hover:bg-bg-tertiary">
      <input type="checkbox" checked={on} onChange={() => toggle(e.key)} className="accent-accent" />
      <span className={cn(on && "text-text-primary")}>{e.title}</span>
    </label>
  );
}

function MiniIndicator({ def, onRemove }: { def: IndicatorDef; onRemove: () => void }) {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<SeriesType> | null>(null);
  const lastSecRef = useRef(-1);
  const backfilledRef = useRef(false);
  const [value, setValue] = useState<number | null>(null);

  // Backfill from seeded signal history (runs once history is available).
  useEffect(() => {
    if (!def.history) return;
    const tryBackfill = () => {
      if (backfilledRef.current || !seriesRef.current) return;
      const data = def.history!().map((p) => ({ time: p.time as UTCTimestamp, value: p.value }));
      if (data.length > 1) {
        seriesRef.current.setData(data);
        lastSecRef.current = data[data.length - 1].time as number;
        backfilledRef.current = true;
      }
    };
    tryBackfill();
    return useSignalStore.subscribe(tryBackfill);
  }, [def]);

  useEffect(() => {
    const c = containerRef.current;
    if (!c) return;
    const chart = createChart(c, { ...CHART_OPTIONS, width: c.clientWidth, height: c.clientHeight, timeScale: { ...CHART_OPTIONS.timeScale, visible: false } });
    seriesRef.current = def.signed
      ? chart.addSeries(BaselineSeries, { baseValue: { type: "price", price: 0 }, topLineColor: COLORS.buy, topFillColor1: "rgba(61,220,132,0.25)", topFillColor2: "rgba(61,220,132,0.04)", bottomLineColor: COLORS.sell, bottomFillColor1: "rgba(255,92,92,0.04)", bottomFillColor2: "rgba(255,92,92,0.25)", lineWidth: 2, priceLineVisible: false, lastValueVisible: false })
      : chart.addSeries(LineSeries, { color: def.color, lineWidth: 2, priceLineVisible: false, lastValueVisible: false });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: c.clientWidth, height: c.clientHeight }));
    ro.observe(c);
    return () => { ro.disconnect(); chart.remove(); chartRef.current = null; seriesRef.current = null; };
  }, [def.signed, def.color]);

  useEffect(() => {
    let raf: number;
    const loop = () => {
      const sec = Math.floor(Date.now() / 1000);
      if (sec !== lastSecRef.current) {
        const v = def.sample();
        if (v !== null && Number.isFinite(v) && seriesRef.current) {
          lastSecRef.current = sec;
          seriesRef.current.update({ time: sec as UTCTimestamp, value: v });
          setValue(v);
        }
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [def]);

  const valueColor = def.signed ? (value !== null && value >= 0 ? "text-buy" : "text-sell") : "text-text-primary";

  return (
    <div className="relative h-28 border-b border-bg-border group">
      <div className="absolute left-2 top-1 z-10 flex items-center gap-2 pointer-events-none">
        <span className="font-ui text-[10px] uppercase tracking-wide text-text-secondary">{def.title}</span>
        {value !== null && <span className={cn("font-data text-xs font-semibold", valueColor)}>{def.format(value)}</span>}
      </div>
      <button onClick={onRemove} title="Remove" className="absolute right-1 top-1 z-20 w-4 h-4 flex items-center justify-center rounded-sm border border-bg-border bg-bg-tertiary text-text-muted opacity-0 group-hover:opacity-100 hover:text-sell hover:border-sell transition">×</button>
      <div ref={containerRef} className="absolute inset-0" />
    </div>
  );
}
