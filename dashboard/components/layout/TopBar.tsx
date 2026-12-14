/**
 * TopBar — global status bar (§9.1), present on all pages.
 *
 * ● RUNNING | ETH-USDC | Regime: RANGING (64%) | Uptime: 4h 23m |
 * Fills: 847 | Net PnL: +$110.52 | Position: -0.847 ETH (42%) |
 * Hedge Δ: -0.21                          [PAUSE]  [KILL]
 *
 * Status dot: green=RUNNING, yellow=PAUSED, red=HALTED, grey=UNKNOWN (the bot
 * does not report its mode). A full-width banner
 * under the bar (role=alert, aria-live assertive) states the halt/pause with
 * its reason, UTC time and the Clear kill / Resume control.
 * PnL: green if >0, red if <0. Position bar color per ProgressBar thresholds.
 * CLEAR KILL (shown only while halted) lifts the kill switch.
 * PAUSE/KILL/CLEAR KILL require PIN confirmation modal (SPEC §3).
 */
"use client";

import { useEffect, useState } from "react";
import { useHalt, useUiStore, type HaltView } from "@/stores/uiStore";
import { useRegimeStore } from "@/stores/regimeStore";
import { usePnlStore } from "@/stores/pnlStore";
import { usePositionStore } from "@/stores/positionStore";
import { useFillStore } from "@/stores/fillStore";
import { useConnectionStore } from "@/stores/connectionStore";
import { useMarketStore } from "@/stores/marketStore";
import { useThrottledStore } from "@/hooks/useThrottled";
import { useHealthStore } from "@/stores/healthStore";
import { usePairStore } from "@/stores/pairStore";
import { useBaseAsset } from "@/hooks/usePair";
import { useAuth } from "@/hooks/useAuth";
import { StatusDot, type StatusKind } from "@/components/ui/StatusDot";
import { ConfirmModal } from "@/components/ui/ConfirmModal";
import { postControl } from "@/lib/controlApi";
import { cn, fmtUptime, fmtUsd } from "@/lib/utils";
import { fmtUtc } from "@/lib/format";
import type { RunMode } from "@/types";

const REGIME_LABEL_CLASS: Record<string, string> = {
  Ranging: "text-regime-ranging",
  Trending: "text-regime-trending",
  Chaotic: "text-regime-chaotic",
};

const MODE_STATUS: Record<HaltView["mode"], StatusKind> = {
  Running: "ok",
  Paused: "warn",
  Killed: "down",
  Unknown: "neutral",
};

/** Run mode in an /api/health body; null if it has none (the bot still waits for its database). */
function reportedMode(body: { mode?: string; halted?: boolean }): RunMode | null {
  if (body.halted === true || body.mode === "Killed") return "Killed";
  return body.mode === "Paused" || body.mode === "Running" ? body.mode : null;
}

const PAPER_MODE = true; // SPEC §1: paper trading only in MVP

function ConnectionBadge() {
  const status = useConnectionStore((s) => s.status);
  const lastMessageAt = useConnectionStore((s) => s.lastMessageAt);
  const attempt = useConnectionStore((s) => s.attempt);
  const [now, setNow] = useState(0);

  useEffect(() => {
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, []);

  const age = lastMessageAt > 0 && now > 0 ? Math.max(0, Math.floor((now - lastMessageAt) / 1000)) : null;
  let label: string;
  let cls: string;
  if (status === "open") {
    label = "LIVE";
    cls = age !== null && age > 5 ? "text-warn border-warn/40 bg-warn/10" : "text-buy border-buy/40 bg-buy/10";
  } else if (status === "connecting" || attempt < 3) {
    label = "RECONNECTING";
    cls = "text-warn border-warn/40 bg-warn/10";
  } else {
    label = "OFFLINE";
    cls = "text-sell border-sell/40 bg-sell/10";
  }
  return (
    <span className="flex items-center gap-1.5 whitespace-nowrap">
      <span
        title={`Bot WebSocket: ${status}`}
        className={cn("font-ui text-xs font-semibold uppercase tracking-wide border rounded-sm px-1.5 py-0.5", cls)}
      >
        {label}
      </span>
      {age !== null && age > 2 && <span className="font-data text-xs text-text-muted">last msg {age}s ago</span>}
    </span>
  );
}

export function TopBar() {
  // WS connection is owned by AppShell; TopBar only needs the token for
  // PAUSE/KILL control calls.
  const { token } = useAuth();

  const { mode, halted, reason: haltReason, at: haltAt } = useHalt();
  const regime = useRegimeStore((s) => s.current);
  const pnl = usePnlStore((s) => s.current);
  const position = usePositionStore((s) => s.current);
  const fillsTotal = useFillStore((s) => s.totalToday);
  const health = useHealthStore((s) => s.current);
  const pairs = usePairStore((s) => s.pairs);
  const selectedPair = usePairStore((s) => s.selected);
  const setPair = usePairStore((s) => s.setSelected);
  const base = useBaseAsset();

  // The WS stream carries no run mode, so a pause made elsewhere (or before a page
  // reload) would show RUNNING. Poll the public /api/health mode every 5 s. A bot
  // that lost its database answers 503 with the same body, so the status code does
  // not matter here; without a readable mode the state is unknown (OPS-02).
  const apiUrl = selectedPair.api;
  useEffect(() => {
    if ((process.env.NEXT_PUBLIC_DATA_MODE ?? "mock") === "mock") return;
    // A response that lands after the pair switched (or the effect was torn
    // down) belongs to the previous instance and must not touch the mode (S1R-06):
    // abort the request and re-check `alive` after every await.
    let alive = true;
    const ctrl = new AbortController();
    const { setMode, setModeUnknown } = useUiStore.getState();
    setModeUnknown();
    const poll = async () => {
      try {
        const res = await fetch(`${apiUrl}/api/health`, { cache: "no-store", signal: ctrl.signal });
        const reported = reportedMode(await res.json());
        if (!alive) return;
        if (reported) setMode(reported);
        else setModeUnknown();
      } catch {
        // Offline, or no JSON. Waiting for the database looks the same: that answer has no CORS headers.
        if (alive) setModeUnknown();
      }
    };
    void poll();
    const id = setInterval(poll, 5000);
    return () => {
      alive = false;
      ctrl.abort();
      clearInterval(id);
    };
  }, [apiUrl]);

  const [modal, setModal] = useState<"pause" | "kill" | "clear" | null>(null);

  const netPnl = pnl?.net ?? 0;
  const symbol = health?.symbol ?? "—";
  const uptimeS = health?.uptime_s ?? 0;
  const positionPct = position?.utilization_pct ?? 0;
  const positionSide = position?.side ?? "FLAT";
  const netEth = position?.net_eth ?? 0;
  // Same mark as the Inventory panel (live mid x |net|). position.net_usd is only
  // refreshed when the bot publishes a position, so it goes stale between fills.
  const liveMid = useThrottledStore(() => useMarketStore.getState().lastTick?.mid ?? 0, 1000);
  const netUsd = liveMid > 0 ? Math.abs(netEth) * liveMid : (position?.net_usd ?? 0);
  const hedgeRatio = position?.hedge_ratio ?? 0;

  const handlePauseConfirm = async (pin: string) => {
    const action = mode === "Paused" ? "unpause" : "pause";
    const res = await postControl(action, pin, token);
    return { ok: res.ok, message: res.message };
  };

  const handleKillConfirm = async (pin: string) => {
    const res = await postControl("kill", pin, token);
    return { ok: res.ok, message: res.message };
  };

  const handleClearKillConfirm = async (pin: string) => {
    const res = await postControl("clear-kill", pin, token);
    return { ok: res.ok, message: res.message };
  };

  return (
    <>
      <header className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-1 min-h-9 bg-bg-secondary border-b border-bg-border font-data text-sm shrink-0">
        <StatusDot status={MODE_STATUS[mode]} pulse={mode !== "Running" && mode !== "Unknown"} label={halted ? "HALTED" : mode.toUpperCase()} />
        {PAPER_MODE && (
          <span className="font-ui text-xs uppercase tracking-wide text-info border border-info/40 bg-info/10 rounded-sm px-1.5 py-0.5">
            PAPER
          </span>
        )}

        <ConnectionBadge />

        {pairs.length > 1 ? (
          <select
            value={selectedPair.symbol}
            onChange={(e) => setPair(e.target.value)}
            title="Switch trading pair"
            aria-label="Trading pair"
            className="bg-bg-tertiary border border-bg-border rounded-sm px-1.5 py-0.5 font-data text-sm text-text-primary focus:outline-none focus:border-info cursor-pointer"
          >
            {pairs.map((p) => (
              <option key={p.symbol} value={p.symbol}>
                {p.symbol}
              </option>
            ))}
          </select>
        ) : (
          <span className="text-text-secondary">{symbol}</span>
        )}

        {/* Secondary stats drop first on narrow screens; Net PnL, Position and the controls never do. */}
        <Stat label="Regime" className="hidden md:inline-flex">
          <span className={cn("font-semibold", regime ? REGIME_LABEL_CLASS[regime.regime] : "text-text-secondary")}>
            {regime ? regime.regime.toUpperCase() : "—"}
            {regime && ` (${Math.round(regime.confidence * 100)}%)`}
          </span>
        </Stat>
        <Stat label="Uptime" className="hidden 2xl:inline-flex">
          <span className="text-text-secondary">{fmtUptime(uptimeS)}</span>
        </Stat>
        <Stat label="Fills" className="hidden lg:inline-flex">
          <span className="text-text-secondary">{fillsTotal}</span>
        </Stat>

        <Stat label="Net PnL">
          <span className={cn("font-semibold", netPnl > 0 ? "text-buy" : netPnl < 0 ? "text-sell" : "text-text-secondary")}>
            {fmtUsd(netPnl)}
          </span>
        </Stat>

        <Stat label="Position">
          <span className="text-text-secondary">
            {netEth >= 0 ? "+" : ""}
            {netEth.toFixed(3)} {base} (${Math.abs(netUsd).toFixed(0)})
          </span>
          {positionSide !== "FLAT" && (
            <span className={cn("font-ui text-xs font-semibold uppercase", positionSide === "SHORT" ? "text-sell" : "text-buy")}>
              {positionSide} {Math.round(positionPct)}%
            </span>
          )}
        </Stat>

        <Stat label="Hedge Δ" className="hidden 2xl:inline-flex">
          <span className="text-text-secondary">{hedgeRatio.toFixed(2)}</span>
        </Stat>

        <div className="flex items-center gap-2 ml-auto shrink-0">
          <button
            onClick={() => setModal("pause")}
            disabled={halted}
            title={halted ? "Disabled while the kill switch is on" : undefined}
            className="font-ui text-xs uppercase tracking-wide font-semibold px-3 py-1 rounded-sm border border-warn text-warn bg-warn/10 hover:bg-warn/20 transition-colors disabled:opacity-40 disabled:cursor-not-allowed"
          >
            {mode === "Paused" ? "Unpause" : "Pause"}
          </button>
          <button
            onClick={() => setModal("kill")}
            disabled={halted}
            title={halted ? "Already halted: use Clear kill" : undefined}
            className="font-ui text-xs uppercase tracking-wide font-semibold px-3 py-1 rounded-sm border border-sell text-sell bg-sell/10 hover:bg-sell/20 transition-colors disabled:opacity-40 disabled:cursor-not-allowed"
          >
            Kill
          </button>
        </div>
      </header>

      {halted && (
        <div
          role="alert"
          aria-live="assertive"
          className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-1.5 bg-sell/20 border-b border-sell text-sell font-data text-sm shrink-0"
        >
          <span className="font-ui text-xs font-bold uppercase tracking-wide">Trading halted</span>
          <span className="text-text-primary break-words min-w-0 flex-1">
            {haltReason ?? "kill switch active"}
            {haltAt ? <span className="text-text-secondary"> ({fmtUtc(haltAt)})</span> : null}
          </span>
          <button
            onClick={() => setModal("clear")}
            title="Lift the kill switch and resume trading (PIN required)"
            className="font-ui text-xs uppercase tracking-wide font-semibold px-3 py-1 rounded-sm border border-info text-info bg-bg-secondary hover:bg-info/20 transition-colors whitespace-nowrap ml-auto"
          >
            Clear kill
          </button>
        </div>
      )}
      {!halted && mode === "Paused" && (
        <div
          role="status"
          aria-live="assertive"
          className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-1.5 bg-warn/15 border-b border-warn text-warn font-data text-sm shrink-0"
        >
          <span className="font-ui text-xs font-bold uppercase tracking-wide">Paused</span>
          <span className="text-text-primary min-w-0 flex-1">No new quotes are placed. Resting orders were cancelled.</span>
          <button
            onClick={() => setModal("pause")}
            className="font-ui text-xs uppercase tracking-wide font-semibold px-3 py-1 rounded-sm border border-warn text-warn bg-bg-secondary hover:bg-warn/20 transition-colors whitespace-nowrap ml-auto"
          >
            Resume
          </button>
        </div>
      )}

      <ConfirmModal
        open={modal === "pause"}
        title={mode === "Paused" ? "Confirm Unpause" : "Confirm Pause"}
        description={
          mode === "Paused"
            ? "Resume new quote placement. Enter PIN to confirm."
            : "No new quotes; resting orders are cancelled. Enter PIN to confirm."
        }
        confirmLabel={mode === "Paused" ? "Unpause" : "Pause"}
        onConfirm={handlePauseConfirm}
        onClose={() => setModal(null)}
      />
      <ConfirmModal
        open={modal === "kill"}
        title="Confirm Kill Switch"
        description="This cancels ALL open paper orders on all venues immediately and halts trading. This action requires the control PIN."
        confirmLabel="Kill"
        danger
        onConfirm={handleKillConfirm}
        onClose={() => setModal(null)}
      />
      <ConfirmModal
        open={modal === "clear"}
        title="Confirm Clear Kill"
        description="Lifts the kill switch and resumes quoting. If a risk limit (e.g. daily loss) is still breached, the bot halts again within about a second. Enter PIN to confirm."
        confirmLabel="Clear kill"
        onConfirm={handleClearKillConfirm}
        onClose={() => setModal(null)}
      />
    </>
  );
}

function Stat({ label, className, children }: { label: string; className?: string; children: React.ReactNode }) {
  return (
    <span className={cn("inline-flex items-center gap-1.5 whitespace-nowrap", className)}>
      <span className="text-text-muted font-ui text-xs uppercase">{label}:</span>
      {children}
    </span>
  );
}
