/**
 * Panel 1.8 — Live Quotes (§9 Page 1).
 * BID/MID/ASK block, SPREAD/SKEW/QUOTE AGE block, BID STATUS/LAST REFRESH/ASK
 * STATUS block. Red blinking "STALE WARNING >500ms" badge when any quote is
 * stale. Aggregates the Binance quote as the "primary" venue display per
 * §9 example (mock quotes are near-identical across venues).
 */
"use client";

import { useQuoteStore } from "@/stores/quoteStore";
import { useBaseAsset } from "@/hooks/usePair";
import { Badge } from "@/components/ui/Badge";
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

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Live Quotes</h3>
        {anyStale && <Badge variant="stale">Stale Warning &gt;500ms</Badge>}
      </div>
      <div className="panel-body flex flex-col gap-3 font-data">
        {/* BID / MID / ASK */}
        <div className="grid grid-cols-3 gap-2 text-center">
          <Block label="Bid Quote">
            <span className="text-buy text-xl font-semibold">{primary.bid.toFixed(2)}</span>
            <span className="text-text-muted text-xs">{primary.bid_size.toFixed(2)} {base}</span>
          </Block>
          <Block label="Mid">
            <span className="text-text-primary text-xl font-semibold">{primary.mid.toFixed(2)}</span>
            <span className="text-text-muted text-xs">&mdash;</span>
          </Block>
          <Block label="Ask Quote">
            <span className="text-sell text-xl font-semibold">{primary.ask.toFixed(2)}</span>
            <span className="text-text-muted text-xs">{primary.ask_size.toFixed(2)} {base}</span>
          </Block>
        </div>

        {/* SPREAD / SKEW / QUOTE AGE */}
        <div className="grid grid-cols-3 gap-2 text-center border-t border-bg-border pt-2">
          <Block label="Spread">
            <span className="text-text-primary text-base">{primary.spread_bps.toFixed(1)} bps</span>
          </Block>
          <Block label="Skew (Inv)">
            <span className={cn("text-base", primary.skew_bps >= 0 ? "text-buy" : "text-sell")}>{fmtBps(primary.skew_bps)}</span>
          </Block>
          <Block label="Quote Age">
            <span className="text-text-secondary text-xs">
              Bid:{primary.bid_age_ms}ms Ask:{primary.ask_age_ms}ms
            </span>
          </Block>
        </div>

        {/* BID STATUS / LAST REFRESH / ASK STATUS */}
        <div className="grid grid-cols-3 gap-2 text-center border-t border-bg-border pt-2">
          <Block label="Bid Status">
            <StatusBadge status={primary.bid_status} />
          </Block>
          <Block label="Last Refresh">
            <span className="text-info text-sm">{primary.last_refresh_ms}ms &#9889;</span>
          </Block>
          <Block label="Ask Status">
            <StatusBadge status={primary.ask_status} />
          </Block>
        </div>
      </div>
    </div>
  );
}

function Block({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex flex-col items-center gap-0.5">
      <span className="font-ui text-xs uppercase tracking-wide text-text-muted">{label}</span>
      {children}
    </div>
  );
}
