/**
 * Session Replay (§9 Page 5). Replays the persisted session from TimescaleDB
 * (via the history endpoints) with variable-speed playback. v1 replays the
 * cumulative-delta signal timeline with a scrolling playhead, value readout at
 * the cursor, and fill markers; controls = start/step/play/speed/end + a
 * scrubber. (Orderbook/price aren't persisted, so the full multi-panel replay is
 * bounded to the persisted signal + fill series.)
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { BaselineSeries, createChart, createSeriesMarkers, type IChartApi, type ISeriesApi, type ISeriesMarkersPluginApi, type SeriesMarker, type Time, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";
import { useAuthStore } from "@/stores/authStore";
import { getJson } from "@/lib/historyApi";
import { EmptyState } from "@/components/ui/EmptyState";
import type { Fill, SignalState } from "@/types";
import { cn, fmtNum } from "@/lib/utils";

const SPEEDS = [0.5, 1, 5, 10, 50, 100] as const;
const WINDOW = 300; // points visible

export function SessionReplay() {
  const apiBase = usePairStore((s) => s.selected.api);
  const pairReady = usePairStore((s) => s.hydrated);
  const token = useAuthStore((s) => s.token);
  const [loaded, setLoaded] = useState(false);
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Baseline"> | null>(null);
  const markersRef = useRef<ISeriesMarkersPluginApi<Time> | null>(null);

  const [data, setData] = useState<{ time: number; cd: number; sig: SignalState }[]>([]);
  const [cursor, setCursor] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [speed, setSpeed] = useState<number>(10);
  const accRef = useRef(0);

  // load history (JWT; waits for the saved pair + token)
  useEffect(() => {
    if (!pairReady || !token) return;
    let cancelled = false;
    (async () => {
      try {
        const [sigs, fills] = await Promise.all([
          getJson<SignalState>(`/api/history/signals?hours=24&max_points=3000`),
          getJson<Fill>(`/api/history/fills?hours=24`),
        ]);
        if (cancelled) return;
        setLoaded(true);
        const bySec = new Map<number, SignalState>();
        for (const s of sigs) bySec.set(Math.floor(new Date(s.timestamp).getTime() / 1000), s);
        const arr = Array.from(bySec.keys()).sort((a, b) => a - b).map((t) => ({ time: t, cd: bySec.get(t)!.cum_delta, sig: bySec.get(t)! }));
        setData(arr);
        setCursor(arr.length ? arr.length - 1 : 0);
        // stash fills for markers
        (window as unknown as { __replayFills?: Fill[] }).__replayFills = fills;
      } catch {
        /* ignore */
      }
    })();
    return () => { cancelled = true; };
  }, [apiBase, pairReady, token]);

  // create chart
  useEffect(() => {
    const c = containerRef.current;
    if (!c) return;
    const chart = createChart(c, { ...CHART_OPTIONS, width: c.clientWidth, height: c.clientHeight });
    seriesRef.current = chart.addSeries(BaselineSeries, { baseValue: { type: "price", price: 0 }, topLineColor: COLORS.buy, bottomLineColor: COLORS.sell, lineWidth: 2, priceLineVisible: false, lastValueVisible: true });
    markersRef.current = createSeriesMarkers(seriesRef.current, []);
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: c.clientWidth, height: c.clientHeight }));
    ro.observe(c);
    return () => { ro.disconnect(); chart.remove(); };
  }, []);

  // set data + fill markers when loaded
  useEffect(() => {
    if (!seriesRef.current || data.length === 0) return;
    seriesRef.current.setData(data.map((d) => ({ time: d.time as UTCTimestamp, value: d.cd })));
    const fills = (window as unknown as { __replayFills?: Fill[] }).__replayFills ?? [];
    const markers: SeriesMarker<Time>[] = fills.map((f) => ({
      time: Math.floor(new Date(f.timestamp).getTime() / 1000) as UTCTimestamp,
      position: f.side === "Buy" ? "belowBar" : "aboveBar",
      color: f.side === "Buy" ? COLORS.info : "#f472b6",
      shape: "circle",
    }));
    markersRef.current?.setMarkers(markers);
  }, [data]);

  // playback loop
  useEffect(() => {
    if (!playing || data.length === 0) return;
    const id = setInterval(() => {
      accRef.current += speed * 0.1; // steps per 100ms tick
      if (accRef.current >= 1) {
        const adv = Math.floor(accRef.current);
        accRef.current -= adv;
        setCursor((c) => {
          const next = c + adv;
          if (next >= data.length - 1) {
            setPlaying(false);
            return data.length - 1;
          }
          return next;
        });
      }
    }, 100);
    return () => clearInterval(id);
  }, [playing, speed, data.length]);

  // scroll visible range to cursor
  useEffect(() => {
    if (!chartRef.current || data.length === 0) return;
    const to = data[Math.min(cursor, data.length - 1)].time;
    const from = data[Math.max(0, cursor - WINDOW)].time;
    try {
      chartRef.current.timeScale().setVisibleRange({ from: from as UTCTimestamp, to: to as UTCTimestamp });
    } catch {
      /* ignore */
    }
  }, [cursor, data]);

  const cur = data[Math.min(cursor, data.length - 1)]?.sig;
  const timeLabel = data.length ? new Date(data[Math.min(cursor, data.length - 1)].time * 1000).toLocaleTimeString() : "—";

  const Btn = ({ onClick, children, active }: { onClick: () => void; children: React.ReactNode; active?: boolean }) => (
    <button onClick={onClick} className={cn("font-data text-xs px-2 py-1 rounded-sm border", active ? "border-info text-info bg-info/10" : "border-bg-border text-text-secondary hover:text-text-primary")}>{children}</button>
  );

  return (
    <div className="flex flex-col h-full min-h-[560px] p-2 gap-2">
      <div className="panel flex-1 min-h-[360px]">
        <div className="panel-header">
          <h3 className="panel-title">Session Replay — Cumulative Delta</h3>
          <span className="font-data text-xs text-text-muted">{data.length} pts · {timeLabel}</span>
        </div>
        <div className="panel-body p-0 relative">
          <div ref={containerRef} className="absolute inset-0" />
          {data.length === 0 && <EmptyState overlay label={loaded ? "No persisted signals in the last 24h" : "Loading session history…"} />}
        </div>
      </div>

      <div className="panel shrink-0 !h-auto">
        <div className="panel-body flex flex-col gap-2 p-2">
          <div className="flex items-center gap-2">
            <Btn onClick={() => setCursor(0)}>⏮</Btn>
            <Btn onClick={() => setCursor((c) => Math.max(0, c - 10))}>⏪</Btn>
            <Btn onClick={() => setPlaying((p) => !p)} active={playing}>{playing ? "⏸ Pause" : "▶ Play"}</Btn>
            <Btn onClick={() => setCursor((c) => Math.min(data.length - 1, c + 10))}>⏩</Btn>
            <Btn onClick={() => setCursor(data.length - 1)}>⏭</Btn>
            <span className="font-ui text-xs text-text-muted ml-2">Speed</span>
            {SPEEDS.map((s) => <Btn key={s} onClick={() => setSpeed(s)} active={speed === s}>{s}x</Btn>)}
          </div>
          <input
            type="range"
            min={0}
            max={Math.max(0, data.length - 1)}
            value={Math.min(cursor, Math.max(0, data.length - 1))}
            onChange={(e) => setCursor(Number(e.target.value))}
            className="w-full accent-info"
          />
          {cur && (
            <div className="grid grid-cols-5 gap-2 font-data text-xs">
              <Readout label="Cum Δ" value={fmtNum(cur.cum_delta, 1)} />
              <Readout label="OFI" value={fmtNum(cur.ofi, 2)} />
              <Readout label="Mom" value={fmtNum(cur.momentum, 2)} />
              <Readout label="Spread" value={`${fmtNum(cur.spread_bps, 1)}b`} />
              <Readout label="Regime conf" value={fmtNum(cur.regime_confidence, 2)} />
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

function Readout({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex flex-col items-center gap-0.5">
      <span className="text-[10px] uppercase tracking-wide text-text-muted">{label}</span>
      <span className="font-semibold text-text-primary">{value}</span>
    </div>
  );
}
