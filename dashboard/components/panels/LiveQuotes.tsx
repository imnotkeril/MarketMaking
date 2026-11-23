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
import { useHalt, useUiStore } from "@/stores/uiStore";
import { cn, fmtBps } from "@/lib/utils";
import type { OrderStatus, Quote } from "@/types";

/** Per-venue quote state: STALE beats everything; ACK/PARTIAL = POSTED, otherwise PULLED. */
function venueState(q: Quote, paused: boolean): { text: string; cls: string } {
  if (q.stale) return { text: "STALE", cls: "text-sell" };
  if (paused) return { text: "PULLED", cls: "text-warn" };
  const live = (s: OrderStatus) => s === "ACK" || s === "PARTIALLY_FILLED";
  if (live(q.bid_status) && live(q.ask_status)) return { text: "POSTED", cls: "text-buy" };
  if (live(q.bid_status) || live(q.ask_status)) return { text: "ONE SIDE", cls: "text-warn" };
  return { text: "PULLED", cls: "text-warn" };
}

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

  const { halted } = useHalt();
  const paused = useUiStore((s) => s.mode) === "Paused";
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

  // While halted every quote is cancelled: never show the last (stale) prices.
  const fmtP = (v: number) =>
    halted ? "-" : v.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  const usd = (v: number) => (halted ? "-" : `$${fmtP(v)}`);
  const dash = (v: string) => (halted ? "-" : v);
  // Liveness is the last refresh (the engine re-validated the quote), not how
  // long a side has rested at one price: with a requote threshold a correct
  // quote can rest for a minute. Refresh older than a few intervals = alarm.
  const refreshCls = (ms: number) => (ms > interval * 6 ? "text-sell" : ms > interval * 2 ? "text-warn" : "text-buy");
  const fmtAge = (ms: number) => (ms >= 10_000 ? `${(ms / 1000).toFixed(0)}s` : ms >= 1000 ? `${(ms / 1000).toFixed(1)}s` : `${Math.round(ms)}ms`);

  return (
    <div className={cn("panel", halted && "opacity-60 grayscale")} aria-disabled={halted || undefined}>
      <div className="panel-header">
        <h3 className="panel-title">Live Quotes</h3>
        <span className="font-data text-xs text-text-muted">{halted ? "halted" : primary.venue}</span>
      </div>
      <div className="panel-body flex flex-col gap-2 font-data">
        {halted && <div className="text-center text-sell text-xs uppercase tracking-wide font-ui">no quotes - halted</div>}
        {/* BID / MID / ASK */}
        <div className="grid grid-cols-3 gap-2">
          <div className="flex flex-col min-w-0">
            <span className="text-[10px] uppercase tracking-wider text-text-muted">Bid Quote</span>
            <span className="text-buy text-base 2xl:text-xl font-semibold leading-7 truncate">{usd(primary.bid)}</span>
            <span className="text-text-muted text-xs">{dash(primary.bid_size.toFixed(4))} {base}</span>
          </div>
          <div className="flex flex-col items-center min-w-0">
            <span className="text-[10px] uppercase tracking-wider text-text-muted">Mid</span>
            <span className="text-text-primary text-base 2xl:text-xl font-semibold leading-7 truncate">{usd(primary.mid)}</span>
          </div>
          <div className="flex flex-col items-end min-w-0">
            <span className="text-[10px] uppercase tracking-wider text-text-muted">Ask Quote</span>
            <span className="text-sell text-base 2xl:text-xl font-semibold leading-7 truncate">{usd(primary.ask)}</span>
            <span className="text-text-muted text-xs">{dash(primary.ask_size.toFixed(4))} {base}</span>
          </div>
        </div>

        <div className="grid grid-cols-3 gap-1.5">
          <Tile label="Spread">
            <span className="text-text-primary text-base">{dash(`${primary.spread_bps.toFixed(1)} bps`)}</span>
          </Tile>
          <Tile label="Skew (Inventory)">
            <span className={cn("text-base", primary.skew_bps >= 0 ? "text-warn" : "text-info")}>{dash(fmtBps(primary.skew_bps))}</span>
          </Tile>
          <Tile label="Resting (at price)">
            {halted ? <span className="text-text-muted">-</span> : <span className="text-xs whitespace-nowrap">
              <span className="text-text-muted">B </span>
              <span className="text-text-primary">{fmtAge(primary.bid_age_ms)}</span>
              <span className="text-text-muted"> A </span>
              <span className="text-text-primary">{fmtAge(primary.ask_age_ms)}</span>
            </span>}
          </Tile>
          <Tile label="Bid Status">
            {halted ? <span className="text-text-muted">-</span> : <StatusBadge status={primary.bid_status} />}
          </Tile>
          <Tile label="Last Refresh">
            <span className={cn("text-lg font-semibold", halted ? "text-text-muted" : refreshCls(primary.last_refresh_ms))}>{halted ? "-" : fmtAge(primary.last_refresh_ms)}</span>
          </Tile>
          <Tile label="Ask Status">
            {halted ? <span className="text-text-muted">-</span> : <StatusBadge status={primary.ask_status} />}
          </Tile>
        </div>
        <div className="flex flex-col gap-0.5 text-[11px]" aria-label="Quote state per venue">
          {Object.values(quotes).map((q) => {
            if (!q) return null;
            const st = halted ? { text: "HALTED", cls: "text-sell" } : venueState(q, paused);
            return (
              <div key={q.venue} className="flex items-center justify-between gap-2">
                <span className="text-text-secondary w-16 truncate">{q.venue}</span>
                <span className="text-text-muted whitespace-nowrap">
                  {halted ? "-" : `${q.spread_bps.toFixed(1)} bps · rest ${fmtAge(Math.max(q.bid_age_ms, q.ask_age_ms))}`}
                </span>
                <span className={cn("w-14 text-right font-semibold", st.cls)}>{st.text}</span>
              </div>
            );
          })}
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
