/**
 * TERM-02 liquidity heatmap: one collector for the trading symbol (the only one
 * whose book the page receives), shared by the charts that show it, and a series
 * primitive that paints it behind the candles. Nothing runs and nothing is held
 * while no chart has it on. A custom series (charts/heatmapSeries) cannot be
 * used here: its 1 s points would enter the time axis and break the candles.
 */
"use client";

import type { CanvasRenderingTarget2D } from "fancy-canvas";
import type { IPrimitivePaneRenderer, IPrimitivePaneView, ISeriesApi, ISeriesPrimitive, SeriesAttachedParameter, Time } from "lightweight-charts";
import { create } from "zustand";
import { colorScale } from "@/components/charts/heatmapSeries";
import { timeToX, type TimeAxis } from "@/lib/drawings";
import {
  HeatRing,
  SAMPLE_MS,
  columnFrom,
  isFresh,
  levelOf,
  observe,
  paint,
  pixelColumns,
  quantileCuts,
  sampleSizes,
  type Freshness,
  type HeatColumn,
} from "@/lib/heatmap";
import { useTmStore } from "@/lib/tmApi";

/** Colour steps of the quantile scale. */
const LEVELS = 16;
/** Sizes the quantiles are estimated from. */
const QUANTILE_SAMPLE = 4096;

const ring = new HeatRing();
let fresh: Freshness | null = null;
let users = 0;
let stop: (() => void) | null = null;
const listeners = new Set<() => void>();

/** `since`: oldest sample held; `live`: the last tick got a sample. */
export const useHeatStatus = create<{ since: number | null; live: boolean }>(() => ({ since: null, live: false }));

function publish(live: boolean): void {
  useHeatStatus.setState({ since: ring.since(), live });
  listeners.forEach((fn) => fn());
}

function reset(): void {
  ring.clear();
  fresh = null;
}

function tick(): void {
  const s = useTmStore.getState();
  const d = s.depth && s.depth.symbol === s.symbol ? s.depth : null;
  const now = Date.now();
  fresh = observe(fresh, d ? d.ts : null, now);
  const size = Number(s.instruments.find((i) => i.symbol === s.symbol)?.tick ?? 0);
  let live = false;
  if (d && s.connected && d.synced && isFresh(fresh, now) && size > 0) {
    // venue time, so that the columns sit on the venue's candles
    const col = columnFrom(d, d.step * size, d.ts + (now - (fresh?.advancedAt ?? now)));
    if (col) {
      ring.push(col);
      live = true;
    }
  }
  publish(live);
}

/** Starts the collector for the first user; the returned call drops it, and with the last one all samples. */
export function acquireHeat(onSample: () => void): () => void {
  listeners.add(onSample);
  if (users++ === 0) {
    const timer = window.setInterval(tick, SAMPLE_MS);
    const off = useTmStore.subscribe((s, prev) => {
      if (s.symbol === prev.symbol) return;
      reset();
      publish(false);
    });
    stop = () => {
      window.clearInterval(timer);
      off();
      reset();
      useHeatStatus.setState({ since: null, live: false });
    };
  }
  return () => {
    listeners.delete(onSample);
    if (--users === 0) {
      stop?.();
      stop = null;
    }
  };
}

/** Level colours as canvas words (little-endian ABGR); larger sizes are more opaque. */
const LUT = Uint32Array.from({ length: LEVELS }, (_, i) => {
  const k = i / (LEVELS - 1);
  const rgb = colorScale(k);
  const hex = rgb.startsWith("#") ? parseInt(rgb.slice(1), 16) : 0;
  const alpha = Math.round(60 + 170 * k);
  return ((alpha << 24) | ((hex & 0xff) << 16) | (hex & 0xff00) | (hex >> 16)) >>> 0;
});

/** Paints the ring behind the candles of one chart; redraws the pixels only when data or view changed. */
export class HeatmapLayer implements ISeriesPrimitive<Time>, IPrimitivePaneView, IPrimitivePaneRenderer {
  private series: ISeriesApi<"Candlestick"> | null = null;
  private requestUpdate: (() => void) | null = null;
  private image: HTMLCanvasElement | null = null;
  private key = "";
  private version = -1;
  private cols: HeatColumn[] = [];
  private cuts: number[] = [];
  private readonly views: readonly IPrimitivePaneView[] = [this];

  constructor(private readonly axis: () => TimeAxis | null) {}

  attached(p: SeriesAttachedParameter<Time>): void {
    this.series = p.series as ISeriesApi<"Candlestick">;
    this.requestUpdate = p.requestUpdate;
  }

  detached(): void {
    this.series = null;
    this.requestUpdate = null;
    this.image = null;
    this.cols = [];
  }

  redraw = (): void => this.requestUpdate?.();

  paneViews(): readonly IPrimitivePaneView[] {
    return this.views;
  }

  zOrder(): "bottom" {
    return "bottom";
  }

  renderer(): IPrimitivePaneRenderer {
    return this;
  }

  draw(target: CanvasRenderingTarget2D): void {
    target.useMediaCoordinateSpace(({ context, mediaSize }) => {
      const width = Math.floor(mediaSize.width);
      const height = Math.floor(mediaSize.height);
      const image = this.raster(width, height);
      if (!image) return;
      context.imageSmoothingEnabled = false;
      context.drawImage(image, 0, 0);
    });
  }

  private raster(width: number, height: number): HTMLCanvasElement | null {
    const series = this.series;
    const axis = this.axis();
    if (!series || !axis || width < 1 || height < 1 || ring.size() === 0) return null;
    const top = series.coordinateToPrice(0);
    const bottom = series.coordinateToPrice(height);
    if (top === null || bottom === null) return null;
    const key = `${ring.version}|${width}|${height}|${axis.t}|${axis.x}|${axis.step}|${axis.spacing}|${top}|${bottom}`;
    if (key === this.key && this.image) return this.image;
    if (ring.version !== this.version) {
      this.version = ring.version;
      this.cols = ring.columns();
      this.cuts = quantileCuts(sampleSizes(this.cols, QUANTILE_SAMPLE), LEVELS);
    }
    const edges = new Float64Array(height + 1);
    for (let y = 0; y <= height; y++) edges[y] = series.coordinateToPrice(y) ?? 0;
    // a sample is drawn a little longer than the step, so that timer jitter leaves no seams
    const wPx = (axis.spacing * SAMPLE_MS * 1.2) / axis.step;
    const colAt = pixelColumns(this.cols, width, (t) => timeToX(axis, t), wPx);
    this.image ??= document.createElement("canvas");
    this.image.width = width;
    this.image.height = height;
    const ctx = this.image.getContext("2d");
    if (!ctx) return null;
    const data = ctx.createImageData(width, height);
    paint(new Uint32Array(data.data.buffer), width, height, colAt, this.cols, edges, (size) => LUT[levelOf(this.cuts, size)]);
    ctx.putImageData(data, 0, 0);
    this.key = key;
    return this.image;
  }
}
