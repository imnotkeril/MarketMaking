/**
 * Panel 1.8 — Live Quotes (§9 Page 1).
 * BID/MID/ASK block, SPREAD/SKEW/QUOTE AGE block, BID STATUS/LAST REFRESH/ASK
 * STATUS block. A stale-data line turns red when any venue quote is stale.
 * Shows the Binance quote as the "primary" venue (quotes are near-identical
 * across venues); the venue name is in the header.
 */
"use client";

import { useQuoteStore } from "@/stores/quoteStore";
import { useRegimeStore } from "@/stores/regimeStore";
import { useBaseAsset } from "@/hooks/usePair";
import { Tile } from "@/components/ui/Tile";
import { cn, fmtBps } from "@/lib/utils";
import type { OrderStatus } from "@/types";

function StatusBadge({ status }: { status: OrderStatus }) {
  const ok = status === "ACK" || status === "FILLED";
  return (
    <span className={cn("font-data text-xs font-semibold uppercase", ok ? "text-buy" : "text-warn")}>
      {status === "ACK" ? "POSTED" : status} {ok ? "✓" : ""}
    </span>
  );
}

export function LiveQuotes() {
  const quotes = useQuoteStore((s) => s.quotes);
  const interval = useRegimeStore((s) => s.current?.interval_ms ?? 500);
  const base = useBaseAsset();
  const primary = quotes.Binance ?? Object.values(quotes)[0];

  const anyStale = Object.values(quotes).some((q) => q?.stale);

  if (!primary) {
    return (
      <div className="panel">
        <div className="panel-header">
          <h3 className="panel-title">Live Quotes</h3>
        </div>
        <div className="panel-body flex items-center justify-center text-text-muted font-ui text-sm">Waiting for quotes...</div>
      </div>
    );
  }

  const fmtP = (v: number) => v.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  // quote age vs the regime's refresh interval: a quote older than a few
  // intervals means the refresh loop is not replacing it
  const ageCls = (ms: number) => (ms > interval * 6 ? "text-sell" : ms > interval * 2 ? "text-warn" : "text-buy");

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Live Quotes</h3>
        <span className="font-data text-xs text-text-muted">{primary.venue}</span>
      </div>
      <div className="panel-body flex flex-col gap-2 font-data">
        {/* BID / MID / ASK */}
        <div className="grid grid-cols-3 gap-2">
          <div className="flex flex-col">
            <span className="text-[10px] uppercase tracking-wider text-text-muted">Bid Quote</span>
            <span className="text-buy text-xl font-semibold leading-7">${fmtP(primary.bid)}</span>
            <span className="text-text-muted text-xs">{primary.bid_size.toFixed(4)} {base}</span>
          </div>
          <div className="flex flex-col items-center">
            <span className="text-[10px] uppercase tracking-wider text-text-muted">Mid</span>
            <span className="text-text-primary text-xl font-semibold leading-7">${fmtP(primary.mid)}</span>
          </div>
          <div className="flex flex-col items-end">
            <span className="text-[10px] uppercase tracking-wider text-text-muted">Ask Quote</span>
            <span className="text-sell text-xl font-semibold leading-7">${fmtP(primary.ask)}</span>
            <span className="text-text-muted text-xs">{primary.ask_size.toFixed(4)} {base}</span>
          </div>
        </div>

        <div className="grid grid-cols-3 gap-1.5">
          <Tile label="Spread">
            <span className="text-text-primary text-base">{primary.spread_bps.toFixed(1)} bps</span>
          </Tile>
          <Tile label="Skew (Inventory)">
            <span className={cn("text-base", primary.skew_bps >= 0 ? "text-warn" : "text-info")}>{fmtBps(primary.skew_bps)}</span>
          </Tile>
          <Tile label="Quote Age">
            <span className="text-xs whitespace-nowrap">
              <span className="text-text-muted">B </span>
              <span className={ageCls(primary.bid_age_ms)}>{primary.bid_age_ms}ms</span>
              <span className="text-text-muted"> A </span>
              <span className={ageCls(primary.ask_age_ms)}>{primary.ask_age_ms}ms</span>
            </span>
          </Tile>
          <Tile label="Bid Status">
            <StatusBadge status={primary.bid_status} />
          </Tile>
          <Tile label="Last Refresh">
            <span className="text-buy text-lg font-semibold">{primary.last_refresh_ms}ms</span>
          </Tile>
          <Tile label="Ask Status">
            <StatusBadge status={primary.ask_status} />
          </Tile>
        </div>
        <div
          className={cn(
            "mt-auto rounded-sm border px-2 py-1 text-xs flex items-center gap-1.5",
            anyStale ? "border-sell/50 bg-sell/10 text-sell" : "border-bg-border text-text-muted",
          )}
        >
          <span className={cn("inline-block w-1.5 h-1.5 rounded-full", anyStale ? "bg-sell animate-pulse-fast" : "bg-buy")} />
          {anyStale ? "STALE WARNING: venue data older than threshold, quoting paused" : "Venue data fresh"}
        </div>
      </div>
    </div>
  );
}
