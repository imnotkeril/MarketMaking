/** TERM-02 series primitive that paints the drawings of a chart above its candles. */
"use client";

import type { CanvasRenderingTarget2D } from "fancy-canvas";
import type { IPrimitivePaneRenderer, IPrimitivePaneView, ISeriesPrimitive, SeriesAttachedParameter, Time } from "lightweight-charts";
import type { Shape } from "@/lib/drawings";

const COLOR = "#c3cddd";
const SELECTED = "#f5c542";

export interface PaintedShape {
  id: string;
  shape: Shape;
  selected: boolean;
}

export class DrawingLayer implements ISeriesPrimitive<Time>, IPrimitivePaneView, IPrimitivePaneRenderer {
  private requestUpdate: (() => void) | null = null;
  private readonly views: readonly IPrimitivePaneView[] = [this];

  constructor(private readonly shapes: () => PaintedShape[]) {}

  attached(p: SeriesAttachedParameter<Time>): void {
    this.requestUpdate = p.requestUpdate;
  }

  detached(): void {
    this.requestUpdate = null;
  }

  redraw = (): void => this.requestUpdate?.();

  paneViews(): readonly IPrimitivePaneView[] {
    return this.views;
  }

  zOrder(): "top" {
    return "top";
  }

  renderer(): IPrimitivePaneRenderer {
    return this;
  }

  draw(target: CanvasRenderingTarget2D): void {
    target.useMediaCoordinateSpace(({ context: ctx, mediaSize }) => {
      for (const { shape: s, selected } of this.shapes()) {
        const color = selected ? SELECTED : COLOR;
        ctx.save();
        ctx.strokeStyle = color;
        ctx.lineWidth = selected ? 2 : 1;
        ctx.beginPath();
        if (s.kind === "hline") {
          ctx.moveTo(0, s.y1);
          ctx.lineTo(mediaSize.width, s.y1);
        } else if (s.kind === "trend") {
          ctx.moveTo(s.x1, s.y1);
          ctx.lineTo(s.x2, s.y2);
        } else {
          ctx.rect(Math.min(s.x1, s.x2), Math.min(s.y1, s.y2), Math.abs(s.x2 - s.x1), Math.abs(s.y2 - s.y1));
          ctx.globalAlpha = 0.08;
          ctx.fillStyle = color;
          ctx.fill();
          ctx.globalAlpha = 1;
        }
        ctx.stroke();
        if (selected) {
          ctx.fillStyle = color;
          const ends = s.kind === "hline" ? [[mediaSize.width / 2, s.y1]] : [[s.x1, s.y1], [s.x2, s.y2]];
          for (const [x, y] of ends) ctx.fillRect(x - 3, y - 3, 6, 6);
        }
        ctx.restore();
      }
    });
  }
}
