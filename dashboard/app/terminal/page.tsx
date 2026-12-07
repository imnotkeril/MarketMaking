/**
 * PAGE 13: Terminal (F2 manual PAPER trading). The `terminal` binary (:8086):
 * DOM ladder, tape, linked candle chart, position and orders for one Binance USD-M perp at a time,
 * order entry by mouse and CScalp-style hotkeys after a PIN unlock.
 * Paper only: orders go to the simulated engine (queue model, retail fees),
 * never to an exchange. Every other page stays read-only (ADR-008).
 */
"use client";

import { useEffect, useState } from "react";
import { CandleChart } from "@/components/terminal/Chart";
import { ClusterSearch } from "@/components/terminal/ClusterSearch";
import { Footprint } from "@/components/terminal/Footprint";
import { Ladder, ladderCursor, recenterLadder } from "@/components/terminal/Ladder";
import { LadderSettings } from "@/components/terminal/LadderSettings";
import { Tape } from "@/components/terminal/Tape";
import { AccountPanel, ControlStrip, HotkeyHelp, OrdersPanel, stepUp } from "@/components/terminal/TerminalPanels";
import { cancelAll, closePosition, placeOrder, reversePosition, useTmFeed, useTmStore } from "@/lib/tmApi";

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
      let handled = true;
      if (k >= "1" && k <= "5") s.setPreset(Number(k) - 1);
      else if (k === "a" && bid !== undefined) void placeOrder({ side: "BUY", kind: "limit", price: bid });
      else if (k === "s" && ask !== undefined) void placeOrder({ side: "SELL", kind: "limit", price: ask });
      else if (k === "t") void placeOrder({ side: "BUY", kind: "market", tif: "ioc" });
      else if (k === "y") void placeOrder({ side: "SELL", kind: "market", tif: "ioc" });
      else if (k === "r") void reversePosition();
      else if (k === "d") void closePosition();
      else if (k === " ") void cancelAll(s.symbol);
      else if (k === "+" || k === "=") stepUp(1);
      else if (k === "-") stepUp(-1);
      else if (k === "c") recenterLadder();
      else if (k === "v") {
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
  const [view, setView] = useState<"chart" | "footprint">("chart");
  return (
    <div className="flex h-full flex-col bg-bg-primary">
      <ControlStrip />
      <div className="grid flex-1 min-h-0 grid-cols-[minmax(320px,420px)_minmax(260px,320px)_1fr] gap-px bg-bg-border">
        <section className="min-h-0 bg-bg-primary flex flex-col">
          <div className="px-2 py-1 text-xs font-ui uppercase tracking-wide text-text-muted border-b border-bg-border">DOM · paper</div>
          <LadderSettings />
          <div className="flex-1 min-h-0">
            <Ladder />
          </div>
        </section>
        <section className="min-h-0 bg-bg-primary flex flex-col">
          <div className="px-2 py-1 text-xs font-ui uppercase tracking-wide text-text-muted border-b border-bg-border">Tape</div>
          <div className="flex-1 min-h-0">
            <Tape />
          </div>
        </section>
        <section className="min-h-0 bg-bg-primary flex flex-col">
          <div className="flex gap-px border-b border-bg-border text-[11px] font-ui uppercase tracking-wide">
            {(["chart", "footprint"] as const).map((t) => (
              <button
                key={t}
                type="button"
                className={`px-3 py-1 ${view === t ? "text-text-primary bg-bg-elevated" : "text-text-muted hover:text-text-primary"}`}
                onClick={() => setView(t)}
              >
                {t}
              </button>
            ))}
          </div>
          <div className={view === "footprint" ? "flex-[5] min-h-[320px]" : "flex-[3] min-h-[200px]"}>{view === "chart" ? <CandleChart /> : <Footprint />}</div>
          {view === "footprint" && (
            <div className="h-36 border-t border-bg-border">
              <ClusterSearch />
            </div>
          )}
          <div className="border-t border-bg-border">
            <AccountPanel />
          </div>
          <div className="flex-[2] min-h-0 border-t border-bg-border">
            <OrdersPanel />
          </div>
          <div className="border-t border-bg-border">
            <HotkeyHelp />
          </div>
        </section>
      </div>
    </div>
  );
}
