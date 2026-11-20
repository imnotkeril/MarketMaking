/**
 * Panel 1.11 — Microstructure Signals → MM Decision panel (§9 Page 1).
 *
 * Instead of five raw, jittery sparklines that don't compose into a decision,
 * this synthesizes the flow signals into ONE actionable read for a market
 * maker:
 *   - PRESSURE: weighted OFI + momentum → directional pressure [-1,1].
 *   - SKEW: what to do with quotes (lean long / short / symmetric).
 *   - ADV. SELECTION: risk of being picked off (strong pressure + rising vol).
 *   - REGIME: context from the classifier.
 * The raw signals stay as a compact secondary row for reference.
 */
"use client";

import { useState } from "react";
import { useSignalStore } from "@/stores/signalStore";
import { useRegimeStore } from "@/stores/regimeStore";
import { Sparkline } from "@/components/ui/Sparkline";
import { cn, fmtNum } from "@/lib/utils";

const WINDOWS = ["30s", "60s", "5m"] as const;
type Window = (typeof WINDOWS)[number];
const WINDOW_POINTS: Record<Window, number> = { "30s": 30, "60s": 60, "5m": 300 };

const OFI_W = 0.6;
const MOM_W = 0.4;

/** Composite directional pressure in [-1,1] (>0 = buyers pressing). */
function pressureOf(ofi: number, momentum: number): number {
  return Math.max(-1, Math.min(1, OFI_W * ofi + MOM_W * momentum));
}

type Tone = "buy" | "sell" | "warn" | "info" | "neutral";

const TONE_CLASS: Record<Tone, string> = {
  buy: "text-buy border-buy/40 bg-buy/10",
  sell: "text-sell border-sell/40 bg-sell/10",
  warn: "text-warn border-warn/40 bg-warn/10",
  info: "text-info border-info/40 bg-info/10",
  neutral: "text-text-muted border-bg-border bg-bg-tertiary/60",
};

function pressureLabel(p: number): { label: string; tone: Tone } {
  if (p > 0.6) return { label: "STRONG BID", tone: "buy" };
  if (p > 0.25) return { label: "BID", tone: "buy" };
  if (p < -0.6) return { label: "STRONG ASK", tone: "sell" };
  if (p < -0.25) return { label: "ASK", tone: "sell" };
  return { label: "NEUTRAL", tone: "neutral" };
}

function skewSuggestion(p: number): { label: string; tone: Tone } {
  if (p > 0.25) return { label: "SKEW UP · LEAN LONG", tone: "buy" };
  if (p < -0.25) return { label: "SKEW DOWN · LEAN SHORT", tone: "sell" };
  return { label: "SYMMETRIC", tone: "neutral" };
}

function advSelectionRisk(p: number, volAccel: number): { label: string; tone: Tone } {
  const strong = Math.abs(p) > 0.5;
  const volRising = volAccel > 0.05;
  if (strong && volRising) return { label: "HIGH", tone: "sell" };
  if (Math.abs(p) > 0.3 || volRising) return { label: "MEDIUM", tone: "warn" };
  return { label: "LOW", tone: "buy" };
}

function regimeTone(regime: string | undefined): Tone {
  if (regime === "Trending") return "buy";
  if (regime === "Chaotic") return "sell";
  return "info"; // Ranging / unknown
}

function Chip({ title, label, tone }: { title: string; label: string; tone: Tone }) {
  return (
    <div className="flex flex-col gap-1">
      <span className="font-ui text-[10px] uppercase tracking-wide text-text-muted">{title}</span>
      <span className={cn("font-ui text-xs font-semibold uppercase tracking-wide px-2 py-1 rounded-sm border text-center", TONE_CLASS[tone])}>
        {label}
      </span>
    </div>
  );
}

export function Signals() {
  const history = useSignalStore((s) => s.history);
  const current = useSignalStore((s) => s.current);
  const regime = useRegimeStore((s) => s.current);
  const [window, setWindow] = useState<Window>("60s");

  const slice = history.slice(-WINDOW_POINTS[window]);

  const ofi = current?.ofi ?? 0;
  const momentum = current?.momentum ?? 0;
  const spread = current?.spread_bps ?? 0;
  const volAccel = current?.vol_accel ?? 0;

  const pressure = pressureOf(ofi, momentum);
  const pressureHist = slice.map((s) => pressureOf(s.ofi, s.momentum));

  const pLabel = pressureLabel(pressure);
  const skew = skewSuggestion(pressure);
  const adv = advSelectionRisk(pressure, volAccel);
  const regTone = regimeTone(regime?.regime);

  // pressure bar geometry: center = 0, fill toward the pressure sign.
  const pct = pressure * 50; // -50..+50
  const fillLeft = pressure >= 0 ? 50 : 50 + pct;
  const fillWidth = Math.abs(pct);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">MM Decision</h3>
        <div className="flex items-center gap-0.5">
          {WINDOWS.map((w) => (
            <button
              key={w}
              onClick={() => setWindow(w)}
              className={cn(
                "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                window === w ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary",
              )}
            >
              {w}
            </button>
          ))}
        </div>
      </div>

      <div className="panel-body flex flex-col gap-3 p-3">
        {/* Pressure gauge */}
        <div className="flex flex-col gap-1.5">
          <div className="flex items-center justify-between">
            <span className="font-ui text-xs uppercase tracking-wide text-text-secondary">Directional Pressure</span>
            <span className={cn("font-data text-sm font-semibold px-1.5 py-0.5 rounded-sm border", TONE_CLASS[pLabel.tone])}>
              {pLabel.label} {pressure >= 0 ? "+" : ""}
              {fmtNum(pressure, 2)}
            </span>
          </div>
          <div className="relative h-3 rounded-sm bg-bg-tertiary overflow-hidden">
            {/* center zero line */}
            <div className="absolute top-0 bottom-0 left-1/2 w-px bg-bg-border" />
            <div
              className={cn("absolute top-0 bottom-0", pressure >= 0 ? "bg-buy" : "bg-sell")}
              style={{ left: `${fillLeft}%`, width: `${fillWidth}%` }}
            />
          </div>
          <div className="h-8">
            <Sparkline data={pressureHist} domain={[-1, 1]} color={pressure >= 0 ? "text-buy" : "text-sell"} className="w-full h-8" width={320} height={32} />
          </div>
        </div>

        {/* Decision chips */}
        <div className="grid grid-cols-3 gap-2">
          <Chip title="Quote Skew" label={skew.label} tone={skew.tone} />
          <Chip title="Adv. Selection" label={adv.label} tone={adv.tone} />
          <Chip title="Regime" label={regime ? `${regime.regime} ${(regime.confidence * 100).toFixed(0)}%` : "—"} tone={regTone} />
        </div>

        {/* Raw signals (compact reference) */}
        <div className="grid grid-cols-4 gap-2 border-t border-bg-border pt-2 font-data text-xs">
          <Mini label="OFI" value={fmtNum(ofi, 2)} tone={ofi >= 0 ? "buy" : "sell"} />
          <Mini label="MOM" value={fmtNum(momentum, 2)} tone={momentum >= 0 ? "buy" : "sell"} />
          <Mini label="SPREAD" value={`${fmtNum(spread, 1)}b`} tone="neutral" />
          <Mini label="VOL ACC" value={fmtNum(volAccel, 3)} tone={volAccel > 0.05 ? "warn" : "neutral"} />
        </div>
      </div>
    </div>
  );
}

function Mini({ label, value, tone }: { label: string; value: string; tone: Tone }) {
  const color = tone === "buy" ? "text-buy" : tone === "sell" ? "text-sell" : tone === "warn" ? "text-warn" : "text-text-secondary";
  return (
    <div className="flex flex-col items-center gap-0.5">
      <span className="text-[10px] uppercase tracking-wide text-text-muted">{label}</span>
      <span className={cn("font-semibold", color)}>{value}</span>
    </div>
  );
}
