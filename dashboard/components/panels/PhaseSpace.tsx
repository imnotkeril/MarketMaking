/**
 * Panel 1.9 — Phase Space (§9 Page 1).
 * 2D scatter: IMBALANCE (X) x MOMENTUM (Y). Purple = Ranging, Green = Trending,
 * Pink/Red = Chaotic. White circle = CURRENT. Trail line = last 60s.
 * Switcher: 2D (Recharts ScatterChart) / 3D (React Three Fiber, mouse rotate).
 */
"use client";

import { useState } from "react";
import dynamic from "next/dynamic";
import {
  CartesianGrid,
  Cell,
  ReferenceLine,
  ResponsiveContainer,
  Scatter,
  ScatterChart,
  Tooltip,
  XAxis,
  YAxis,
  ZAxis,
} from "recharts";
import { useSignalStore } from "@/stores/signalStore";
import { cn } from "@/lib/utils";
import type { Regime } from "@/types";

const PhaseSpace3D = dynamic(() => import("@/components/charts/PhaseSpace3D").then((m) => m.PhaseSpace3D), {
  ssr: false,
  loading: () => <div className="absolute inset-0 flex items-center justify-center text-text-muted font-ui text-sm">Loading 3D...</div>,
});

const REGIME_COLOR: Record<Regime, string> = {
  Ranging: "#9966ff",
  Trending: "#00cc66",
  Chaotic: "#ff6644",
};

type ViewMode = "2D" | "3D";

export function PhaseSpace() {
  const trail = useSignalStore((s) => s.phaseSpaceTrail);
  const [view, setView] = useState<ViewMode>("2D");

  const points = trail.map((p, i) => ({
    x: p.imbalance,
    y: p.momentum,
    regime: p.regime,
    isCurrent: i === trail.length - 1,
  }));

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Phase Space</h3>
        <div className="flex items-center gap-0.5">
          {(["2D", "3D"] as ViewMode[]).map((v) => (
            <button
              key={v}
              onClick={() => setView(v)}
              className={cn(
                "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                view === v ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary",
              )}
            >
              {v}
            </button>
          ))}
        </div>
      </div>
      <div className="panel-body p-0 relative">
        {view === "2D" ? (
          <ResponsiveContainer width="100%" height="100%">
            <ScatterChart margin={{ top: 8, right: 8, left: 0, bottom: 0 }}>
              <CartesianGrid strokeDasharray="2 2" stroke="#1a1a1a" />
              <XAxis
                type="number"
                dataKey="x"
                name="Imbalance"
                domain={[-1, 1]}
                tick={{ fill: "#888888", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" }}
                axisLine={{ stroke: "#2a2a2a" }}
                tickLine={false}
                label={{ value: "IMBALANCE", position: "insideBottom", offset: -2, fill: "#555555", fontSize: 10 }}
              />
              <YAxis
                type="number"
                dataKey="y"
                name="Momentum"
                domain={[-1, 1]}
                tick={{ fill: "#888888", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" }}
                axisLine={{ stroke: "#2a2a2a" }}
                tickLine={false}
                width={32}
                label={{ value: "MOMENTUM", angle: -90, position: "insideLeft", fill: "#555555", fontSize: 10 }}
              />
              <ZAxis range={[24, 24]} />
              <ReferenceLine x={0} stroke="#2a2a2a" />
              <ReferenceLine y={0} stroke="#2a2a2a" />
              <Tooltip
                contentStyle={{ background: "#1a1a1a", border: "1px solid #2a2a2a", fontSize: 11, fontFamily: "var(--font-jetbrains-mono)" }}
                labelStyle={{ color: "#aaaaaa" }}
                formatter={(value, name) => [typeof value === "number" ? value.toFixed(3) : String(value), String(name)]}
              />
              <Scatter data={points} fill="#9966ff" isAnimationActive={false}>
                {points.map((p, i) => (
                  <Cell
                    key={i}
                    fill={p.isCurrent ? "#ffffff" : REGIME_COLOR[p.regime]}
                    fillOpacity={p.isCurrent ? 1 : 0.6}
                    stroke={p.isCurrent ? "#ffffff" : "none"}
                    strokeWidth={p.isCurrent ? 1.5 : 0}
                  />
                ))}
              </Scatter>
            </ScatterChart>
          </ResponsiveContainer>
        ) : (
          <PhaseSpace3D trail={trail} />
        )}
      </div>
      <div className="panel-footer flex items-center gap-3">
        <span style={{ color: REGIME_COLOR.Ranging }}>● Ranging</span>
        <span style={{ color: REGIME_COLOR.Trending }}>● Trending</span>
        <span style={{ color: REGIME_COLOR.Chaotic }}>● Chaotic</span>
        <span className="text-text-primary">○ Current</span>
        <span className="text-text-muted ml-auto">Trail: last 60s</span>
      </div>
    </div>
  );
}
