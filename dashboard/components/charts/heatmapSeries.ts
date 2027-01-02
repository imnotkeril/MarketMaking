/**
 * heatmapSeries — a lightweight-charts v5 custom series that renders an
 * orderbook "volume at price" heatmap INSIDE the chart engine, so it inherits
 * native pan / zoom / price-scale / crosshair (like the Print Chart) instead of
 * the old hand-rolled canvas that couldn't be moved or scaled.
 *
 * Each data point is one time column carrying the full set of price levels
 * (bids + asks) and their aggregated size. The renderer paints one colored cell
 * per level; color = log-normalized volume (viridis). `priceValueBuilder`
 * reports each column's [low, high] price span so the chart auto-scales the
 * price axis to keep the whole book in view.
 */
import {
  type CustomData,
  type CustomSeriesPricePlotValues,
  type ICustomSeriesPaneRenderer,
  type ICustomSeriesPaneView,
  type PaneRendererCustomData,
  type PriceToCoordinateConverter,
  type Time,
  type CustomSeriesOptions,
  type WhitespaceData,
  customSeriesDefaultOptions,
} from "lightweight-charts";
import type { CanvasRenderingTarget2D } from "fancy-canvas";
import { scaleSequential } from "d3-scale";
import { interpolateViridis } from "d3-scale-chromatic";

export interface HeatmapCell {
  price: number;
  vol: number;
}

export interface HeatmapColumn extends CustomData<Time> {
  time: Time;
  cells: HeatmapCell[];
  low: number;
  high: number;
  mid: number;
}

/** Viridis over 0..1; the terminal chart heatmap (components/terminal/heatmapLayer) uses it too. */
export const colorScale = scaleSequential(interpolateViridis).domain([0, 1]);

/** Median positive gap between sorted prices → one book level's price step. */
function medianStep(prices: number[]): number {
  const sorted = [...prices].sort((a, b) => a - b);
  let sum = 0;
  let n = 0;
  for (let i = 1; i < sorted.length; i++) {
    const d = sorted[i] - sorted[i - 1];
    if (d > 0) {
      sum += d;
      n++;
    }
  }
  return n > 0 ? sum / n : 1;
}

class HeatmapRenderer implements ICustomSeriesPaneRenderer {
  private _data: PaneRendererCustomData<Time, HeatmapColumn> | null = null;
  private _maxVol = 1;
  private _levelStep = 1;

  update(data: PaneRendererCustomData<Time, HeatmapColumn>): void {
    this._data = data;

    // Color anchor = 90th percentile of volumes, NOT the global max. Orderbook
    // depth is heavy-tailed: a couple of huge walls would otherwise pin the
    // whole map to the dark (low) end of the scale. Anchoring at p90 (and
    // clipping above) lets mid-size levels reach the bright colors so the map
    // actually reads as a heatmap instead of a faint purple wash.
    const vols: number[] = [];
    for (const bar of data.bars) {
      const cells = bar.originalData?.cells;
      if (!cells) continue;
      for (const c of cells) vols.push(c.vol);
    }
    vols.sort((a, b) => a - b);
    const p90 = vols.length > 0 ? vols[Math.floor(vols.length * 0.9)] : 1;
    this._maxVol = Math.max(p90, 1);

    const last = data.bars[data.bars.length - 1]?.originalData;
    this._levelStep = last?.cells ? medianStep(last.cells.map((c) => c.price)) : 1;
  }

  draw(target: CanvasRenderingTarget2D, priceConverter: PriceToCoordinateConverter): void {
    const data = this._data;
    if (!data || data.visibleRange === null) return;
    const range = data.visibleRange;
    const maxVol = this._maxVol;
    const step = this._levelStep;

    target.useMediaCoordinateSpace((scope) => {
      const ctx = scope.context;
      const logDenom = Math.log1p(maxVol);
      const barW = data.barSpacing + 1;

      for (let i = range.from; i < range.to; i++) {
        const bar = data.bars[i];
        const cells = bar.originalData?.cells; // pre-sorted ascending by price
        if (!cells || cells.length === 0) continue;
        const x = bar.x - barW / 2;

        // Fill each price LANE — from the midpoint to the level below up to the
        // midpoint to the level above — so adjacent levels tile with no gaps and
        // a resting wall reads as one solid horizontal band across time (the way
        // Bookmap-style heatmaps look) instead of a dotted line of cells.
        for (let j = 0; j < cells.length; j++) {
          const c = cells[j];
          const prevP = j > 0 ? cells[j - 1].price : c.price - step;
          const nextP = j < cells.length - 1 ? cells[j + 1].price : c.price + step;
          const top = (c.price + nextP) / 2;
          const bot = (c.price + prevP) / 2;
          const yTop = priceConverter(top);
          const yBot = priceConverter(bot);
          if (yTop === null || yBot === null) continue;
          const h = Math.max(1, yBot - yTop);
          const intensity = logDenom > 0 ? Math.min(1, Math.log1p(c.vol) / logDenom) : 0;
          ctx.fillStyle = colorScale(intensity);
          ctx.fillRect(x, yTop, barW, h);
        }
      }
    });
  }
}

export class HeatmapSeries implements ICustomSeriesPaneView<Time, HeatmapColumn> {
  private _renderer = new HeatmapRenderer();

  renderer(): HeatmapRenderer {
    return this._renderer;
  }

  update(data: PaneRendererCustomData<Time, HeatmapColumn>): void {
    this._renderer.update(data);
  }

  priceValueBuilder(plotRow: HeatmapColumn): CustomSeriesPricePlotValues {
    // [smallest, largest, current] — drives auto-scaling + crosshair.
    return [plotRow.low, plotRow.high, plotRow.mid];
  }

  isWhitespace(data: HeatmapColumn | WhitespaceData<Time>): data is WhitespaceData<Time> {
    return (data as HeatmapColumn).cells === undefined;
  }

  defaultOptions(): CustomSeriesOptions {
    return { ...customSeriesDefaultOptions };
  }
}
