/**
 * F2-14 lock screen: covers the workspace while the daily loss / profit lock
 * (or the kill) is on. Shows why and when it lifts (next UTC day); there is no
 * override here: the lock lives in the server's risk gate. Only risk-reducing
 * actions stay: close the position (reduce-only) and cancel open orders.
 */
"use client";

import { useEffect, useState } from "react";
import { cancelAll, closePosition, useTmStore } from "@/lib/tmApi";

function left(ms: number): string {
  if (ms <= 0) return "now";
  const s = Math.floor(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return `${h}h ${String(m).padStart(2, "0")}m ${String(s % 60).padStart(2, "0")}s`;
}

export function LockScreen() {
  const lock = useTmStore((s) => s.account?.lock ?? null);
  const killed = useTmStore((s) => s.account?.killed ?? false);
  // select the stable array, filter outside: a selector returning a new array loops zustand v5
  const positions = useTmStore((s) => s.account?.positions);
  const pos = (positions ?? []).filter((p) => p.qty !== 0);
  const orders = useTmStore((s) => s.account?.open_orders.length ?? 0);
  const symbol = useTmStore((s) => s.symbol);
  const [now, setNow] = useState(() => Date.now());

  // depend on a primitive: `lock` is a new object on every account message,
  // which would restart the 1 s timer and stall the countdown (R-03)
  const active = lock !== null || killed;
  useEffect(() => {
    if (!active) return;
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, [active]);

  if (!lock && !killed) return null;
  const here = pos.find((p) => p.symbol === symbol);
  return (
    <div role="alertdialog" aria-label="Trading locked" className="absolute inset-0 z-[100] flex items-center justify-center bg-bg-primary/85 backdrop-blur-sm">
      <div className="w-[420px] rounded border border-sell bg-bg-elevated p-5 font-ui text-sm">
        <div className="mb-2 text-lg font-semibold text-sell">Trading locked for the day</div>
        <div className="mb-3 text-text-primary">{lock?.reason ?? "kill switch is on"}</div>
        {lock && (
          <div className="mb-3 grid grid-cols-2 gap-1 font-data text-xs">
            <span className="text-text-muted">locked at</span>
            <span>{new Date(lock.at).toLocaleTimeString()}</span>
            <span className="text-text-muted">unlocks (UTC day)</span>
            <span>{new Date(lock.until).toLocaleString()}</span>
            <span className="text-text-muted">time left</span>
            <span data-testid="lock-left">{left(lock.until - now)}</span>
          </div>
        )}
        <div className="mb-3 text-xs text-text-muted">
          New orders are refused until then. No override here: the lock is in the risk gate. Step away from the screen.
        </div>
        <div className="flex gap-2">
          <button
            type="button"
            disabled={!here}
            onClick={() => void closePosition()}
            className="rounded border border-bg-border px-2 py-1 text-text-primary disabled:opacity-40"
          >
            Close {symbol} position{here ? ` (${here.qty})` : ""}
          </button>
          <button
            type="button"
            disabled={orders === 0}
            onClick={() => void cancelAll()}
            className="rounded border border-bg-border px-2 py-1 text-text-primary disabled:opacity-40"
          >
            Cancel all orders ({orders})
          </button>
        </div>
        {pos.length > (here ? 1 : 0) && (
          <div className="mt-2 text-xs text-warn">Open positions on other symbols: {pos.filter((p) => p !== here).map((p) => `${p.symbol} ${p.qty}`).join(", ")}</div>
        )}
      </div>
    </div>
  );
}
