/**
 * uiStore — local UI state: run mode (Running/Paused/Killed) reflected by
 * the top bar status dot (§9.1). In mock mode, PAUSE/KILL just flip this
 * local state (no backend); in live mode it's updated optimistically and
 * then corrected by the next `tick`/`health` message if the server disagrees.
 *
 * `largePrintUsd` is the shared "large print" threshold in USD notional, used
 * by the Print Chart (bubble ring + tail badge) and the Tape (LARGE tiers), so
 * one setting means the same thing for every pair (10 ETH != 10 BTC).
 */
import { create } from "zustand";
import type { RunMode } from "@/types";
import { usePositionStore } from "@/stores/positionStore";

export const LARGE_PRINT_USD_OPTIONS = [10_000, 50_000, 100_000, 250_000, 1_000_000] as const;
export const DEFAULT_LARGE_PRINT_USD = 50_000;

interface UiState {
  /** Last known mode; only meaningful while `modeKnown`. */
  mode: RunMode;
  /** The bot confirmed `mode` (always true on mock data). Never show RUNNING without it (OPS-02). */
  modeKnown: boolean;
  setMode: (m: RunMode) => void;
  setModeUnknown: () => void;
  largePrintUsd: number;
  setLargePrintUsd: (usd: number) => void;
}

export const useUiStore = create<UiState>((set) => ({
  mode: "Running",
  modeKnown: (process.env.NEXT_PUBLIC_DATA_MODE ?? "mock") === "mock",
  setMode: (m) => set({ mode: m, modeKnown: true }),
  setModeUnknown: () => set({ modeKnown: false }),
  largePrintUsd: DEFAULT_LARGE_PRINT_USD,
  setLargePrintUsd: (usd) => set({ largePrintUsd: usd }),
}));

export interface HaltView {
  /** Effective mode: "Killed" whenever the bot reports a halt, "Unknown" until it confirms one. */
  mode: RunMode | "Unknown";
  halted: boolean;
  reason: string | null;
  at: string | null;
}

/**
 * Effective run state. The bot's halt (risk-triggered or manual kill) arrives
 * on the position message with its reason (H-B12); `mode` follows /api/health
 * (polled by TopBar) and the control clicks made in this browser.
 */
export function useHalt(): HaltView {
  const mode = useUiStore((s) => (s.modeKnown ? s.mode : "Unknown"));
  const position = usePositionStore((s) => s.current);
  const halted = position?.halted === true || mode === "Killed";
  return {
    mode: halted ? "Killed" : mode,
    halted,
    reason: position?.halted ? (position.halt_reason ?? null) : null,
    at: position?.halted ? (position.halted_at ?? null) : null,
  };
}

/** Compact USD label: $10k, $250k, $1M. */
export function fmtUsdCompact(usd: number): string {
  if (usd >= 1_000_000) return `$${+(usd / 1_000_000).toFixed(1)}M`;
  if (usd >= 1_000) return `$${+(usd / 1_000).toFixed(1)}k`;
  return `$${Math.round(usd)}`;
}
