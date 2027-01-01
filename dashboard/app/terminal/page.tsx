/**
 * PAGE 13: Terminal (F2 manual PAPER trading). The `terminal` binary (:8086):
 * grid workspace (F2-12): DOM ladder, tape, footprint, 1-6 linked charts, position and orders; saved layouts,
 * order entry by mouse and CScalp-style hotkeys after a PIN unlock.
 * Paper only: orders go to the simulated engine (queue model, retail fees),
 * never to an exchange. Every other page stays read-only (ADR-008).
 */
"use client";

import { useEffect } from "react";
import { AlertBanner } from "@/components/terminal/Alerts";
import { DayStats } from "@/components/terminal/DayStats";
import { LockScreen } from "@/components/terminal/LockScreen";
import { ladderCursor, recenterLadder } from "@/components/terminal/Ladder";
import { ControlStrip, stepUp } from "@/components/terminal/TerminalPanels";
import { Workspace } from "@/components/terminal/Workspace";
import { cancelAll, closePosition, placeOrder, reversePosition, useTmFeed, useTmStore } from "@/lib/tmApi";
import { actionFor } from "@/lib/workspace";

function typing(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  if (!el) return false;
  return el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName) || el.closest("[role=dialog]") !== null;
}

function useHotkeys(): void {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey || typing(e.target) || e.repeat) return;
      const s = useTmStore.getState();
      const bid = s.book?.bids[0]?.[0];
      const ask = s.book?.asks[0]?.[0];
      const k = e.key.toLowerCase();
      const act = actionFor(s.hotkeys, k);
      let handled = true;
      if (k >= "1" && k <= "5") s.setPreset(Number(k) - 1);
      else if (act === "buyBid" && bid !== undefined) void placeOrder({ side: "BUY", kind: "limit", price: bid });
      else if (act === "sellAsk" && ask !== undefined) void placeOrder({ side: "SELL", kind: "limit", price: ask });
      else if (act === "buyMkt") void placeOrder({ side: "BUY", kind: "market", tif: "ioc" });
      else if (act === "sellMkt") void placeOrder({ side: "SELL", kind: "market", tif: "ioc" });
      else if (act === "reverse") void reversePosition();
      else if (act === "close") void closePosition();
      else if (act === "cancelAll") void cancelAll(s.symbol);
      else if (act === "stepUp") stepUp(1);
      else if (act === "stepDown") stepUp(-1);
      else if (act === "center") recenterLadder();
      else if (act === "stop") {
        const p = ladderCursor.price;
        const last = s.market?.last ?? (bid !== undefined && ask !== undefined ? (bid + ask) / 2 : undefined);
        if (p !== null && last !== undefined && last !== null) void placeOrder({ side: p > last ? "BUY" : "SELL", kind: "stop_market", trigger: p, reduceOnly: false });
      } else handled = false;
      if (handled) e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
}

export default function TerminalPage() {
  useTmFeed();
  useHotkeys();
  return (
    <div className="flex h-full flex-col overflow-clip bg-bg-primary">
      <AlertBanner />
      <ControlStrip />
      <DayStats />
      <div className="relative flex min-h-0 flex-1 flex-col">
        <Workspace />
        <LockScreen />
      </div>
    </div>
  );
}
