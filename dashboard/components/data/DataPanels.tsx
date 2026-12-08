/**
 * F1 data page panels (`platform`, :8085, public market data only). Terminal
 * style: `.panel` cards. Data from `usePfStore` (fed by `usePfFeed`).
 */
"use client";

import { useMemo } from "react";
import { EmptyState } from "@/components/ui/EmptyState";
import { Tile } from "@/components/ui/Tile";
import { num, usd, usePfStore, VENUE_SHORT, type PfFilters } from "@/lib/pfApi";
import { cn, fmtTime } from "@/lib/utils";
import type { PfStream } from "@/types";

const TH = "font-normal px-1.5 py-1";
const TD = "px-1.5 py-0.5 text-right";
const STREAMS = ["book", "bbo", "trades", "funding", "mark", "open_interest", "liquidations"] as const;
const STREAM_SHORT: Record<string, string> = { open_interest: "oi", liquidations: "liqs" };
/** Streams that legitimately stay quiet for minutes. */
const SPARSE = new Set(["liquidations", "funding", "open_interest"]);
const SELECT = "bg-bg-tertiary border border-bg-border rounded-sm px-1 py-0.5 text-text-primary";

function Panel({ title, right, children, footer }: { title: string; right?: React.ReactNode; children: React.ReactNode; footer?: React.ReactNode }) {
  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">{title}</h3>
        {right && <div className="font-data text-[10px] text-text-muted truncate ml-2">{right}</div>}
      </div>
      <div className="panel-body p-0 overflow-auto">{children}</div>
      {footer && <div className="panel-footer">{footer}</div>}
    </div>
  );
}

function v(venue: string): string {
  return VENUE_SHORT[venue] ?? venue;
}

/** KPI strip: recorder, feed, catalog. */
export function PfSummary() {
  const state = useStateOrNull();
  const connected = usePfStore((s) => s.connected);
  const catalog = usePfStore((s) => s.catalog);
  if (!state) return <Panel title="Data platform"><EmptyState label="Waiting for platform (:8085)…" /></Panel>;
  const r = state.recorder;
  const hours = Math.max(0, (Date.parse(state.timestamp) - Date.parse(state.started_at)) / 3.6e6);
  const stale = state.streams.filter((s) => !SPARSE.has(s.stream) && (s.last_age_s ?? 1e9) > 30).length;
  const gaps = state.streams.reduce((a, s) => a + s.gaps, 0);
  const offsets = Array.from(new Map(state.streams.filter((s) => s.clock_offset_ms !== null).map((s) => [s.venue, s.clock_offset_ms])).entries());
  return (
    <Panel
      title="Data platform"
      right={
        <span>
          run {state.run_id} · {hours.toFixed(1)} h · feed <span className={connected ? "text-buy" : "text-sell"}>{connected ? "live" : "down"}</span> · PUBLIC DATA ONLY
        </span>
      }
    >
      <div className="grid grid-cols-3 lg:grid-cols-6 gap-1.5 p-2">
        <Tile label="Recording">
          <span className={cn("font-data text-sm font-semibold", r.db ? "text-buy" : "text-sell")}>{r.db ? "DB on" : "no DB"}</span>
          <span className="font-data text-[10px] text-text-muted">
            {r.full_instruments} full · {r.bbo_instruments} bbo
          </span>
        </Tile>
        <Tile label="Events / s">
          <span className="font-data text-sm text-text-primary">{r.events_per_s.toFixed(0)}</span>
          <span className="font-data text-[10px] text-text-muted">{(r.events_total / 1e6).toFixed(2)}M total</span>
        </Tile>
        <Tile label="Streams stale > 30 s">
          <span className={cn("font-data text-sm", stale > 0 ? "text-warn" : "text-buy")}>
            {stale}/{state.streams.length}
          </span>
        </Tile>
        <Tile label="Gaps since start">
          <span className={cn("font-data text-sm", gaps > 0 ? "text-warn" : "text-text-primary")}>{gaps}</span>
        </Tile>
        <Tile label="Clock offset (venue − host)">
          <span className="font-data text-[10px] text-text-secondary">
            {offsets.length === 0 ? "–" : offsets.map(([venue, o]) => `${v(venue)} ${((o ?? 0) / 1000).toFixed(2)}s`).join(" · ")}
          </span>
        </Tile>
        <Tile label="Catalog">
          <span className="font-data text-sm text-text-primary">{catalog ? catalog.venues.reduce((a, x) => a + x.instruments, 0).toLocaleString("en-US") : "–"}</span>
          <span className="font-data text-[10px] text-text-muted">{catalog?.refreshed_at ? `refreshed ${fmtTime(catalog.refreshed_at)}` : "not refreshed"}</span>
        </Tile>
      </div>
    </Panel>
  );
}

function useStateOrNull() {
  return usePfStore((s) => s.state);
}

function cellColor(s: PfStream | undefined): string {
  if (!s || s.last_age_s === null) return "text-text-muted";
  if (SPARSE.has(s.stream)) return s.last_age_s > 3600 ? "text-warn" : "text-text-secondary";
  if (s.last_age_s > 60) return "text-sell";
  if (s.last_age_s > 10) return "text-warn";
  return "text-buy";
}

/** Venue x stream matrix: events per minute, last event age, gaps. */
export function PfStreamMatrix() {
  const state = useStateOrNull();
  const venues = useMemo(() => Array.from(new Set((state?.streams ?? []).map((s) => s.venue))).sort(), [state]);
  if (!state || state.streams.length === 0) return <Panel title="Stream health"><EmptyState label="No events yet" /></Panel>;
  const cell = (venue: string, stream: string) => state.streams.find((s) => s.venue === venue && s.stream === stream);
  return (
    <Panel title="Stream health" right="events / min (as delivered) · age of the last event · gaps" footer={<span>green ≤ 10 s · amber ≤ 60 s · red older; liquidations / funding / OI are sparse by nature</span>}>
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-left")}>Venue</th>
            {STREAMS.map((s) => (
              <th key={s} className={cn(TH, "text-right")}>
                {STREAM_SHORT[s] ?? s}
              </th>
            ))}
            <th className={cn(TH, "text-right")}>clock</th>
          </tr>
        </thead>
        <tbody>
          {venues.map((venue) => {
            const any = state.streams.find((s) => s.venue === venue);
            return (
              <tr key={venue} className="border-t border-bg-border/40">
                <td className="px-1.5 py-0.5 text-left text-text-primary">{v(venue)}</td>
                {STREAMS.map((stream) => {
                  const s = cell(venue, stream);
                  return (
                    <td key={stream} className={cn(TD, cellColor(s))} title={s?.last_gap ? `last gap: ${s.last_gap}` : undefined}>
                      {s ? (
                        <>
                          {s.rows_per_min.toLocaleString("en-US")}
                          <span className="text-text-muted text-[10px]"> {s.last_age_s === null ? "" : `${s.last_age_s.toFixed(0)}s`}</span>
                          {s.gaps > 0 && <span className="text-warn text-[10px]"> ·{s.gaps}g</span>}
                        </>
                      ) : (
                        "·"
                      )}
                    </td>
                  );
                })}
                <td className={cn(TD, "text-text-secondary")}>{any?.clock_offset_ms === null || any?.clock_offset_ms === undefined ? "–" : `${(any.clock_offset_ms / 1000).toFixed(2)}s`}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </Panel>
  );
}

function Seg<T extends string>({ value, options, onChange }: { value: T; options: readonly T[]; onChange: (v: T) => void }) {
  return (
    <div className="flex border border-bg-border rounded-sm overflow-hidden">
      {options.map((o) => (
        <button
          key={o}
          type="button"
          onClick={() => onChange(o)}
          className={cn("px-1.5 py-0.5 font-data text-[10px] uppercase", o === value ? "bg-bg-tertiary text-text-primary" : "text-text-muted hover:text-text-secondary")}
        >
          {o}
        </button>
      ))}
    </div>
  );
}

const MODE_COLOR: Record<string, string> = { full: "text-buy", bbo: "text-accent", off: "text-text-muted" };
const CLASS_COLOR: Record<string, string> = { T1: "text-buy", T2: "text-warn", T3: "text-text-muted" };

/** Catalog table with filters (server-side filter, best volume first). */
export function PfCatalogTable() {
  const catalog = usePfStore((s) => s.catalog);
  const filters = usePfStore((s) => s.filters);
  const setFilters = usePfStore((s) => s.setFilters);
  const venues = catalog?.venues ?? [];
  return (
    <Panel
      title="Instrument catalog"
      right={catalog ? `${catalog.rows.length}/${catalog.total} shown · refresh every ${catalog.refresh_min} min` : undefined}
      footer={
        <span>
          {venues.map((x) => `${v(x.venue)} ${x.instruments} (T1 ${x.t1} · T2 ${x.t2} · full ${x.full} · bbo ${x.bbo})${x.error ? " ERR" : ""}`).join("  |  ")}
        </span>
      }
    >
      <div className="flex flex-wrap items-center gap-2 px-2 py-1 border-b border-bg-border/60 sticky top-0 bg-bg-secondary z-20 font-data text-[10px] text-text-muted">
        <select value={filters.venue} onChange={(e) => setFilters({ venue: e.target.value })} className={SELECT} aria-label="Venue">
          <option value="all">all venues</option>
          {Object.keys(VENUE_SHORT).map((x) => (
            <option key={x} value={x}>
              {x}
            </option>
          ))}
        </select>
        <Seg<PfFilters["kind"]> value={filters.kind} options={["all", "perp", "spot"] as const} onChange={(kind) => setFilters({ kind })} />
        <Seg<PfFilters["cls"]> value={filters.cls} options={["all", "T1", "T2", "T3"] as const} onChange={(cls) => setFilters({ cls })} />
        <Seg<PfFilters["mode"]> value={filters.mode} options={["recorded", "full", "bbo", "off", "all"] as const} onChange={(mode) => setFilters({ mode })} />
        <input value={filters.q} onChange={(e) => setFilters({ q: e.target.value })} placeholder="symbol…" className={cn(SELECT, "w-24")} aria-label="Symbol filter" />
      </div>
      {!catalog || catalog.rows.length === 0 ? (
        <EmptyState label={catalog ? "No instrument passes the filters" : "Loading catalog…"} />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-[25px] bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className={cn(TH, "text-left")}>Venue</th>
              <th className={cn(TH, "text-left")}>Symbol</th>
              <th className={cn(TH, "text-left")}>Kind</th>
              <th className={cn(TH, "text-right")} title="24 h quote volume, USD-quoted pairs only">Vol 24h</th>
              <th className={cn(TH, "text-right")} title="Median spread: 24 h of 10 s samples when recorded, else catalog ticker snapshots">Spread bps</th>
              <th className={cn(TH, "text-right")} title="Both sides within 10 bps of mid (recorded books only)">Depth 10</th>
              <th className={cn(TH, "text-right")} title="Both sides within 50 bps of mid (recorded books only)">Depth 50</th>
              <th className={cn(TH, "text-right")}>OI</th>
              <th className={cn(TH, "text-right")} title="Published per-pair maker fee (Gate, MEXC)">Maker bps</th>
              <th className={cn(TH, "text-right")}>Class</th>
              <th className={cn(TH, "text-right")}>Record</th>
            </tr>
          </thead>
          <tbody>
            {catalog.rows.map((r) => (
              <tr key={`${r.venue}:${r.symbol}:${r.kind}`} className="border-t border-bg-border/40 hover:bg-bg-tertiary/40">
                <td className="px-1.5 py-0.5 text-left text-text-secondary">{v(r.venue)}</td>
                <td className="px-1.5 py-0.5 text-left text-text-primary">{r.symbol}</td>
                <td className="px-1.5 py-0.5 text-left text-text-muted">{r.kind}</td>
                <td className={TD}>{usd(r.vol_24h_usd)}</td>
                <td className={TD}>{num(r.median_spread_bps, r.median_spread_bps !== null && r.median_spread_bps < 1 ? 3 : 1)}</td>
                <td className={TD}>{usd(r.depth_10bps_usd)}</td>
                <td className={TD}>{usd(r.depth_50bps_usd)}</td>
                <td className={TD}>{usd(r.oi_usd)}</td>
                <td className={TD}>{num(r.maker_fee_bps, 1)}</td>
                <td className={cn(TD, r.class ? CLASS_COLOR[r.class] : "text-text-muted")}>{r.class ?? "–"}</td>
                <td className={cn(TD, MODE_COLOR[r.record_mode])}>{r.record_mode}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

/** Funding / mark / basis / OI of every recorded perp. */
export function PfFundingTable() {
  const state = useStateOrNull();
  const rows = useMemo(() => [...(state?.funding ?? [])].sort((a, b) => (b.oi_usd ?? 0) - (a.oi_usd ?? 0)), [state]);
  if (rows.length === 0) return <Panel title="Funding / OI"><EmptyState label="No funding yet" /></Panel>;
  return (
    <Panel title="Funding / OI" right="current (predicted) rate per interval · APR from the interval">
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-left")}>Venue</th>
            <th className={cn(TH, "text-left")}>Symbol</th>
            <th className={cn(TH, "text-right")}>Rate bps</th>
            <th className={cn(TH, "text-right")}>APR</th>
            <th className={cn(TH, "text-right")}>Next</th>
            <th className={cn(TH, "text-right")}>Mark</th>
            <th className={cn(TH, "text-right")} title="(mark − index) / index">Basis bps</th>
            <th className={cn(TH, "text-right")}>OI</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={`${r.venue}:${r.symbol}`} className="border-t border-bg-border/40">
              <td className="px-1.5 py-0.5 text-left text-text-secondary">{v(r.venue)}</td>
              <td className="px-1.5 py-0.5 text-left text-text-primary">{r.symbol}</td>
              <td className={cn(TD, (r.rate_bps ?? 0) > 0 ? "text-buy" : (r.rate_bps ?? 0) < 0 ? "text-sell" : "")}>{num(r.rate_bps, 2)}</td>
              <td className={TD}>{r.apr_pct === null ? "–" : `${r.apr_pct.toFixed(1)}%`}</td>
              <td className={cn(TD, "text-text-muted")}>{r.next_funding ? fmtTime(r.next_funding) : "–"}</td>
              <td className={TD}>{r.mark === null ? "–" : r.mark.toPrecision(6)}</td>
              <td className={TD}>{num(r.basis_bps, 1)}</td>
              <td className={TD}>{usd(r.oi_usd)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}

/** Recent forced liquidations + per-venue totals. */
export function PfLiquidations() {
  const state = useStateOrNull();
  const liqs = state?.liquidations ?? [];
  const totals = state?.liq_totals ?? [];
  return (
    <Panel
      title="Liquidations"
      right={totals.length > 0 ? totals.map((t) => `${v(t.venue)} ${t.count} · L ${usd(t.long_usd)} / S ${usd(t.short_usd)}`).join(" · ") : undefined}
      footer={<span>sell order = a long was liquidated · since start, recorded perps only</span>}
    >
      {liqs.length === 0 ? (
        <EmptyState label="No liquidations yet" />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className={cn(TH, "text-left")}>Time</th>
              <th className={cn(TH, "text-left")}>Venue</th>
              <th className={cn(TH, "text-left")}>Symbol</th>
              <th className={cn(TH, "text-right")}>Long/Short</th>
              <th className={cn(TH, "text-right")}>Price</th>
              <th className={cn(TH, "text-right")}>USD</th>
            </tr>
          </thead>
          <tbody>
            {liqs.map((l, i) => (
              <tr key={`${l.time}-${i}`} className="border-t border-bg-border/40">
                <td className="px-1.5 py-0.5 text-left text-text-muted">{fmtTime(l.time)}</td>
                <td className="px-1.5 py-0.5 text-left text-text-secondary">{v(l.venue)}</td>
                <td className="px-1.5 py-0.5 text-left text-text-primary">{l.symbol}</td>
                <td className={cn(TD, l.side === "sell" ? "text-sell" : "text-buy")}>{l.side === "sell" ? "long" : "short"}</td>
                <td className={TD}>{l.price.toPrecision(6)}</td>
                <td className={TD}>{usd(l.usd)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

/** Fee tiers per venue and symbol group (config/fees). */
export function PfFees() {
  const fees = usePfStore((s) => s.fees);
  if (fees.length === 0) return <Panel title="Fee tiers"><EmptyState label="No fee schedules loaded" /></Panel>;
  return (
    <Panel title="Fee tiers" right="bps · negative maker = rebate · what-if = MM program, not reachable on paper" footer={<span>config/fees/*.yaml · see docs/platform/FEES.md for sources</span>}>
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-left")}>Venue</th>
            <th className={cn(TH, "text-left")}>Tier</th>
            <th className={cn(TH, "text-left")}>Group</th>
            <th className={cn(TH, "text-right")}>Maker</th>
            <th className={cn(TH, "text-right")}>Taker</th>
            <th className={cn(TH, "text-left")}>Requirement</th>
            <th className={cn(TH, "text-right")}>Checked</th>
          </tr>
        </thead>
        <tbody>
          {fees.map((f) => (
            <tr key={`${f.venue}:${f.tier}:${f.group}`} className="border-t border-bg-border/40" title={f.source}>
              <td className="px-1.5 py-0.5 text-left text-text-secondary">{f.venue}</td>
              <td className={cn("px-1.5 py-0.5 text-left", f.what_if ? "text-accent" : "text-text-primary")}>
                {f.tier}
                {f.what_if ? " (what-if)" : ""}
              </td>
              <td className="px-1.5 py-0.5 text-left text-text-muted" title={f.symbols.join(", ")}>
                {f.group}
                {f.symbols.length > 0 ? ` (${f.symbols.length})` : ""}
              </td>
              <td className={cn(TD, f.maker_bps < 0 ? "text-buy" : "")}>{f.maker_bps.toFixed(2)}</td>
              <td className={TD}>{f.taker_bps.toFixed(2)}</td>
              <td className="px-1.5 py-0.5 text-left text-text-muted truncate max-w-[16rem]">{f.requirement ?? ""}</td>
              <td className={cn(TD, "text-text-muted")}>{f.checked}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}
