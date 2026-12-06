/**
 * S6 screener page panels: where is market making worth it. Terminal style
 * (`.panel` cards with the salmon title tab). Rank = measured net per fill of
 * a simulated passive touch quote: edge + markout - maker fee (bps), not the
 * quoted spread. Data from `useScrStore` (fed by `useScrFeed`).
 */
"use client";

import { useMemo } from "react";
import { CartesianGrid, Legend, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { EmptyState } from "@/components/ui/EmptyState";
import { Tile } from "@/components/ui/Tile";
import { RC_INIT } from "@/components/charts/chartTheme";
import { age, bps, filterSort, netColor, num, usdK, useScrStore, type ScrSortKey } from "@/lib/scrApi";
import { cn, fmtTime } from "@/lib/utils";
import type { ScrRow, ScrVenue, ScrWindow } from "@/types";

const AXIS_TICK = { fill: "#5d6878", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const TH = "font-normal px-1.5 py-1 whitespace-nowrap";
const TD = "px-1.5 py-0.5 text-right whitespace-nowrap";
const VENUE_CLS: Record<string, string> = { gate: "text-[#5aa9ff]", mexc: "text-[#3ddc84]", binance: "text-[#f0b90b]" };
const NEW_DAYS = 30;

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

/** Collector status: per venue universe / candidates / slots / clock. */
export function ScrStatusPanel() {
  const status = useScrStore((s) => s.status);
  const error = useScrStore((s) => s.error);
  if (!status) return <Panel title="Screener"><EmptyState label={error ?? "Waiting for the screener (:8084)…"} /></Panel>;
  const hours = Math.max(0, (Date.parse(status.timestamp) - Date.parse(status.started_at)) / 3.6e6);
  return (
    <Panel
      title="Screener"
      right={
        <span>
          run {status.run_id} · {hours.toFixed(1)} h · window {Math.round(status.window_s / 60)} min · ${status.quote_usd} touch quote · PUBLIC DATA
          {error && <span className="text-sell"> · {error}</span>}
        </span>
      }
    >
      <div className="grid grid-cols-3 gap-1.5 p-2">
        {status.venues.map((v) => (
          <Tile key={v.venue} label={v.venue.toUpperCase()}>
            <div className="font-data text-[11px] leading-4 text-text-secondary">
              <div>
                <span className="text-text-primary">{v.candidates}</span>/{v.universe} coins · <span className="text-accent">{v.new_listings}</span> new ·{" "}
                {v.samples_done} windows
              </div>
              <div className="truncate" title={v.active.map((a) => `${a.symbol} ${a.n_books}b/${a.n_trades}t`).join(", ")}>
                now: {v.active.length === 0 ? "–" : v.active.map((a) => a.symbol.replace("/USDT", "")).join(" ")}
              </div>
              <div>
                fee {v.default_fee_bps} bps · clock {v.clock_offset_ms === null ? "–" : `${v.clock_offset_ms > 0 ? "+" : ""}${(v.clock_offset_ms / 1000).toFixed(1)} s`}
                {v.errors > 0 && (
                  <span className="text-warn" title={v.last_error ?? undefined}>
                    {" "}
                    · {v.errors} err
                  </span>
                )}
                {v.backoff_until && <span className="text-sell"> · backoff</span>}
              </div>
            </div>
          </Tile>
        ))}
      </div>
    </Panel>
  );
}

const COLS: { key: ScrSortKey | null; label: string; title: string }[] = [
  { key: null, label: "#", title: "rank under the current sort" },
  { key: null, label: "Coin", title: "venue / symbol" },
  { key: "age_days", label: "Age", title: "since listing (Gate buy_start or first daily candle)" },
  { key: "vol_24h_usd", label: "Vol 24h", title: "venue 24 h quote volume" },
  { key: "spread_med_bps", label: "Spread", title: "median quoted spread, bps" },
  { key: "depth10_usd", label: "D10", title: "median quote notional within 10 bps of mid (both sides)" },
  { key: null, label: "D50", title: "median quote notional within 50 bps of mid" },
  { key: "trades_per_h", label: "Tr/h", title: "prints per sampled hour" },
  { key: "vol_1h_bps", label: "σ1h", title: "realized volatility of the mid, bps per sqrt(hour)" },
  { key: "n_fills", label: "Fills", title: "simulated passive touch fills" },
  { key: "edge_bps", label: "Edge", title: "fill price vs mid at the fill, bps" },
  { key: "mk5_bps", label: "Mk5s", title: "mid move 5 s after the fill, maker-signed (negative = adverse)" },
  { key: "mk30_bps", label: "Mk30s", title: "mid move 30 s after the fill, maker-signed" },
  { key: null, label: "Fee", title: "maker fee, bps" },
  { key: "net5_bps", label: "Net5s", title: "edge + 5 s markout - fee, bps per fill" },
  { key: "net30_bps", label: "Net30s", title: "edge + 30 s markout - fee, bps per fill" },
  { key: "est_day_usd", label: "$/day", title: "fill notional per sampled hour x 24 x net5 (one $ quote per side)" },
  { key: null, label: "Win", title: "sampling windows aggregated (lost = some trades missed)" },
];

/** The ranked table with filters. Click a row for the drill-down. */
export function ScrRanking() {
  const ranking = useScrStore((s) => s.ranking);
  const filters = useScrStore((s) => s.filters);
  const sort = useScrStore((s) => s.sort);
  const win = useScrStore((s) => s.window);
  const date = useScrStore((s) => s.date);
  const selected = useScrStore((s) => s.selected);
  const { setWindow, setDate, setFilters, sortBy, select } = useScrStore.getState();
  const rows = useMemo(() => filterSort(ranking?.rows ?? [], filters, sort), [ranking, filters, sort]);
  const total = ranking?.rows.length ?? 0;
  const positive = rows.filter((r) => (r.net5_bps ?? -1) > 0).length;
  return (
    <Panel
      title="Where MM is worth it"
      right={ranking ? `${rows.length}/${total} coins · ${positive} net5 > 0 · ${fmtTime(ranking.generated_at)}` : undefined}
      footer={
        <span>
          rank = edge + markout − maker fee of a simulated ${useScrStore.getState().status?.quote_usd ?? 100} touch quote (S4-L01 queue rules), not the quoted spread · bps per fill
        </span>
      }
    >
      <div className="flex flex-wrap items-center gap-2 px-2 py-1 border-b border-bg-border/60 sticky top-0 bg-bg-secondary z-20 font-data text-[10px] text-text-muted">
        <Seg<ScrVenue | "all"> value={filters.venue} options={["all", "gate", "mexc", "binance"] as const} onChange={(v) => setFilters({ venue: v })} />
        <Seg<ScrWindow> value={win} options={["1h", "6h", "24h", "day"] as const} onChange={setWindow} />
        {win === "day" && (
          <input
            type="date"
            value={date ?? new Date().toISOString().slice(0, 10)}
            onChange={(e) => setDate(e.target.value || null)}
            className="bg-bg-tertiary border border-bg-border rounded-sm px-1 py-0.5 text-text-primary"
          />
        )}
        <label className="flex items-center gap-1">
          age ≤
          <select
            value={filters.maxAgeDays ?? ""}
            onChange={(e) => setFilters({ maxAgeDays: e.target.value === "" ? null : Number(e.target.value) })}
            className="bg-bg-tertiary border border-bg-border rounded-sm px-1 py-0.5 text-text-primary"
          >
            <option value="">any</option>
            <option value="7">7d</option>
            <option value="30">30d</option>
            <option value="90">90d</option>
            <option value="365">1y</option>
          </select>
        </label>
        <label className="flex items-center gap-1">
          vol 24h ≥
          <select
            value={filters.minVol24h}
            onChange={(e) => setFilters({ minVol24h: Number(e.target.value) })}
            className="bg-bg-tertiary border border-bg-border rounded-sm px-1 py-0.5 text-text-primary"
          >
            <option value="0">any</option>
            <option value="100000">$100k</option>
            <option value="500000">$500k</option>
            <option value="1000000">$1M</option>
            <option value="10000000">$10M</option>
          </select>
        </label>
        <label className="flex items-center gap-1">
          fills ≥
          <select
            value={filters.minFills}
            onChange={(e) => setFilters({ minFills: Number(e.target.value) })}
            className="bg-bg-tertiary border border-bg-border rounded-sm px-1 py-0.5 text-text-primary"
          >
            <option value="0">0</option>
            <option value="5">5</option>
            <option value="20">20</option>
            <option value="50">50</option>
            <option value="200">200</option>
          </select>
        </label>
      </div>
      {rows.length === 0 ? (
        <EmptyState label={total === 0 ? "No sampled windows yet (first rows after one window)" : "No coin passes the filters"} />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-[25px] bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              {COLS.map((c) => (
                <th
                  key={c.label}
                  title={c.title}
                  onClick={c.key ? () => sortBy(c.key as ScrSortKey) : undefined}
                  className={cn(TH, c.label === "Coin" ? "text-left" : "text-right", c.key && "cursor-pointer hover:text-text-secondary", sort.key === c.key && "text-accent")}
                >
                  {c.label}
                  {sort.key === c.key ? (sort.desc ? " ↓" : " ↑") : ""}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((r, i) => (
              <RankRow
                key={`${r.venue}-${r.symbol}`}
                r={r}
                i={i}
                active={selected?.venue === r.venue && selected.symbol === r.symbol}
                onClick={() => select(r.venue, r.symbol)}
              />
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

function RankRow({ r, i, active, onClick }: { r: ScrRow; i: number; active: boolean; onClick: () => void }) {
  const isNew = r.age_days !== null && r.age_days <= NEW_DAYS;
  return (
    <tr onClick={onClick} className={cn("border-b border-bg-border/40 cursor-pointer hover:bg-bg-tertiary/60", active && "bg-bg-tertiary")}>
      <td className={cn(TD, "text-text-muted")}>{i + 1}</td>
      <td className="px-1.5 py-0.5 text-left whitespace-nowrap">
        <span className={cn("uppercase text-[10px] mr-1", VENUE_CLS[r.venue])}>{r.venue.slice(0, 4)}</span>
        <span className="text-text-primary">{r.symbol.replace("/USDT", "")}</span>
        {isNew && <span className="ml-1 text-[9px] text-accent border border-accent/50 rounded-sm px-0.5">NEW</span>}
      </td>
      <td className={cn(TD, isNew ? "text-accent" : "text-text-muted")}>{age(r.age_days)}</td>
      <td className={cn(TD, "text-text-secondary")}>{usdK(r.vol_24h_usd)}</td>
      <td className={cn(TD, "text-text-primary")}>{num(r.spread_med_bps)}</td>
      <td className={cn(TD, "text-text-secondary")}>{usdK(r.depth10_usd)}</td>
      <td className={cn(TD, "text-text-secondary")}>{usdK(r.depth50_usd)}</td>
      <td className={cn(TD, "text-text-secondary")}>{num(r.trades_per_h, 0)}</td>
      <td className={cn(TD, "text-text-secondary")}>{num(r.vol_1h_bps, 0)}</td>
      <td className={cn(TD, "text-text-primary")}>{r.n_fills}</td>
      <td className={cn(TD, "text-text-primary")}>{bps(r.edge_bps)}</td>
      <td className={cn(TD, netColor(r.mk5_bps))}>{bps(r.mk5_bps)}</td>
      <td className={cn(TD, netColor(r.mk30_bps))}>{bps(r.mk30_bps)}</td>
      <td className={cn(TD, "text-text-muted")}>{num(r.fee_bps, 0)}</td>
      <td className={cn(TD, "font-semibold", netColor(r.net5_bps))}>{bps(r.net5_bps)}</td>
      <td className={cn(TD, netColor(r.net30_bps))}>{bps(r.net30_bps)}</td>
      <td className={cn(TD, netColor(r.est_day_usd))}>{r.est_day_usd === null ? "–" : `${r.est_day_usd >= 0 ? "+" : ""}${r.est_day_usd.toFixed(2)}`}</td>
      <td className={cn(TD, r.lost_windows > 0 ? "text-warn" : "text-text-muted")} title={r.lost_windows > 0 ? `${r.lost_windows} window(s) may have missed trades` : undefined}>
        {r.windows}
        {r.lost_windows > 0 ? "*" : ""}
      </td>
    </tr>
  );
}

/** Selected coin: spread / edge / markout / net per window over time + daily rows. */
export function ScrCoinDrill() {
  const coin = useScrStore((s) => s.coin);
  const selected = useScrStore((s) => s.selected);
  const data = useMemo(
    () =>
      (coin?.samples ?? []).map((p) => ({
        t: p.time,
        spread: p.spread_med_bps,
        edge: p.edge_bps,
        mk5: p.mk5_bps,
        net5: p.net5_bps,
        net30: p.net30_bps,
        fills: p.n_fills,
      })),
    [coin],
  );
  if (!selected) return <Panel title="Coin drill-down"><EmptyState label="Click a coin in the ranking" /></Panel>;
  const title = `${selected.venue.toUpperCase()} ${selected.symbol}`;
  const fills = coin?.samples.reduce((a, p) => a + p.n_fills, 0) ?? 0;
  return (
    <Panel
      title="Coin drill-down"
      right={
        <span>
          {title} · {coin?.samples.length ?? 0} windows / 7 d · {fills} fills · fee {num(coin?.maker_fee_bps, 0)} bps
          {coin?.listed_at ? ` · listed ${coin.listed_at.slice(0, 10)}${coin.listed_src === "kline_cap" ? " or earlier" : ""}` : ""}
        </span>
      }
    >
      <div className="flex flex-col h-full">
        <div className="flex-1 min-h-[140px] p-1">
          {data.length === 0 ? (
            <EmptyState label={coin ? "No windows for this coin in the last 7 days" : "Loading…"} />
          ) : (
            <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
              <LineChart data={data} margin={{ top: 8, right: 14, left: 0, bottom: 0 }}>
                <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
                <XAxis
                  dataKey="t"
                  type="number"
                  domain={["dataMin", "dataMax"]}
                  tickFormatter={(v: number) =>
                    new Date(v * 1000).toLocaleString("en-US", { hour12: false, month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" })
                  }
                  tick={AXIS_TICK}
                  axisLine={{ stroke: "#1e2633" }}
                  tickLine={false}
                />
                <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={40} domain={["auto", "auto"]} unit="" />
                <ReferenceLine y={0} stroke="#5d6878" strokeDasharray="4 3" />
                <Tooltip
                  contentStyle={{ background: "#0c1118", border: "1px solid #1e2633", fontSize: 11, fontFamily: "var(--font-jetbrains-mono)" }}
                  labelFormatter={(v) => new Date(Number(v) * 1000).toLocaleString("en-US", { hour12: false })}
                  formatter={(v, n) => (n === "fills" ? String(v) : v === null || v === undefined ? "–" : `${Number(v).toFixed(1)} bps`)}
                />
                <Legend iconType="plainline" wrapperStyle={{ fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" }} />
                <Line type="monotone" dataKey="spread" name="spread" stroke="#8a94a6" dot={false} strokeWidth={1} isAnimationActive={false} connectNulls />
                <Line type="monotone" dataKey="edge" name="edge" stroke="#5aa9ff" dot={false} strokeWidth={1.2} isAnimationActive={false} connectNulls />
                <Line type="monotone" dataKey="mk5" name="markout 5s" stroke="#f0b90b" dot={false} strokeWidth={1.2} isAnimationActive={false} connectNulls />
                <Line type="monotone" dataKey="net5" name="net 5s" stroke="#f0a6ac" dot={{ r: 1.5 }} strokeWidth={2} isAnimationActive={false} connectNulls />
                <Line type="monotone" dataKey="net30" name="net 30s" stroke="#3ddc84" dot={false} strokeWidth={1} strokeDasharray="3 2" isAnimationActive={false} connectNulls />
              </LineChart>
            </ResponsiveContainer>
          )}
        </div>
        {coin && coin.daily.length > 0 && (
          <table className="w-full font-data text-xs border-collapse border-t border-bg-border">
            <thead className="bg-bg-tertiary">
              <tr className="text-text-muted uppercase tracking-wide">
                <th className={cn(TH, "text-left")}>Day (UTC)</th>
                <th className={cn(TH, "text-right")}>Win</th>
                <th className={cn(TH, "text-right")}>Spread</th>
                <th className={cn(TH, "text-right")}>Fills</th>
                <th className={cn(TH, "text-right")}>Edge</th>
                <th className={cn(TH, "text-right")}>Mk5s</th>
                <th className={cn(TH, "text-right")}>Net5s</th>
                <th className={cn(TH, "text-right")}>Net30s</th>
              </tr>
            </thead>
            <tbody>
              {[...coin.daily].reverse().map((d) => (
                <tr key={d.day ?? ""} className="border-b border-bg-border/40">
                  <td className="px-1.5 py-0.5 text-text-secondary">{d.day}</td>
                  <td className={cn(TD, "text-text-muted")}>{d.windows}</td>
                  <td className={cn(TD, "text-text-primary")}>{num(d.spread_med_bps)}</td>
                  <td className={cn(TD, "text-text-primary")}>{d.n_fills}</td>
                  <td className={cn(TD, "text-text-primary")}>{bps(d.edge_bps)}</td>
                  <td className={cn(TD, netColor(d.mk5_bps))}>{bps(d.mk5_bps)}</td>
                  <td className={cn(TD, "font-semibold", netColor(d.net5_bps))}>{bps(d.net5_bps)}</td>
                  <td className={cn(TD, netColor(d.net30_bps))}>{bps(d.net30_bps)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </Panel>
  );
}

/** Coins listed in the last 30 days (sampled first by the scheduler). */
export function ScrListings() {
  const listings = useScrStore((s) => s.listings);
  const select = useScrStore((s) => s.select);
  return (
    <Panel title="New listings" right={`${listings.length} in 30 d · metrics = last 7 d`}>
      {listings.length === 0 ? (
        <EmptyState label="No recent listings found yet (ages fill in as daily candles are looked up)" />
      ) : (
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className={cn(TH, "text-left")}>Coin</th>
              <th className={cn(TH, "text-right")}>Age</th>
              <th className={cn(TH, "text-right")}>Vol 24h</th>
              <th className={cn(TH, "text-right")}>Chg</th>
              <th className={cn(TH, "text-right")}>Spread</th>
              <th className={cn(TH, "text-right")}>Fills</th>
              <th className={cn(TH, "text-right")}>Mk5s</th>
              <th className={cn(TH, "text-right")}>Net5s</th>
            </tr>
          </thead>
          <tbody>
            {listings.map((l) => (
              <tr
                key={`${l.venue}-${l.symbol}`}
                onClick={() => select(l.venue, l.symbol)}
                className="border-b border-bg-border/40 cursor-pointer hover:bg-bg-tertiary/60"
              >
                <td className="px-1.5 py-0.5 whitespace-nowrap">
                  <span className={cn("uppercase text-[10px] mr-1", VENUE_CLS[l.venue])}>{l.venue.slice(0, 4)}</span>
                  <span className="text-text-primary">{l.symbol.replace("/USDT", "")}</span>
                </td>
                <td className={cn(TD, "text-accent")}>{age(l.age_days)}</td>
                <td className={cn(TD, "text-text-secondary")}>{usdK(l.vol_24h_usd)}</td>
                <td className={cn(TD, netColor(l.change_24h_pct))}>{l.change_24h_pct === null ? "–" : `${l.change_24h_pct.toFixed(1)}%`}</td>
                <td className={cn(TD, "text-text-primary")}>{num(l.spread_med_bps)}</td>
                <td className={cn(TD, "text-text-secondary")}>{l.windows > 0 ? l.n_fills : "–"}</td>
                <td className={cn(TD, netColor(l.mk5_bps))}>{bps(l.mk5_bps)}</td>
                <td className={cn(TD, "font-semibold", netColor(l.net5_bps))}>{bps(l.net5_bps)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

function median(v: number[]): number | null {
  if (v.length === 0) return null;
  const s = [...v].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}

/** Per-venue medians of the current window (coins with >= the min fills). */
export function ScrVenueSummary() {
  const ranking = useScrStore((s) => s.ranking);
  const minFills = useScrStore((s) => s.filters.minFills);
  const rows = useMemo(() => {
    const all = ranking?.rows ?? [];
    return (["gate", "mexc", "binance"] as const).map((v) => {
      const r = all.filter((x) => x.venue === v && x.n_fills >= minFills);
      const vals = (k: keyof ScrRow) => r.map((x) => x[k]).filter((x): x is number => typeof x === "number");
      return {
        venue: v,
        coins: r.length,
        positive: r.filter((x) => (x.net5_bps ?? -1) > 0).length,
        spread: median(vals("spread_med_bps")),
        edge: median(vals("edge_bps")),
        mk5: median(vals("mk5_bps")),
        fee: median(vals("fee_bps")),
        net5: median(vals("net5_bps")),
        pre: median(r.filter((x) => x.net5_bps !== null && x.fee_bps !== null).map((x) => (x.net5_bps ?? 0) + (x.fee_bps ?? 0))),
      };
    });
  }, [ranking, minFills]);
  return (
    <Panel title="Venues" right={`medians over coins with ≥ ${minFills} fills`}>
      <table className="w-full font-data text-xs border-collapse">
        <thead className="sticky top-0 bg-bg-tertiary z-10">
          <tr className="text-text-muted uppercase tracking-wide">
            <th className={cn(TH, "text-left")}>Venue</th>
            <th className={cn(TH, "text-right")}>Coins</th>
            <th className={cn(TH, "text-right")}>Net&gt;0</th>
            <th className={cn(TH, "text-right")}>Spread</th>
            <th className={cn(TH, "text-right")}>Edge</th>
            <th className={cn(TH, "text-right")}>Mk5s</th>
            <th className={cn(TH, "text-right")} title="net5 before the fee = edge + markout">Pre-fee</th>
            <th className={cn(TH, "text-right")}>Fee</th>
            <th className={cn(TH, "text-right")}>Net5s</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={r.venue} className="border-b border-bg-border/40">
              <td className={cn("px-1.5 py-0.5 uppercase", VENUE_CLS[r.venue])}>{r.venue}</td>
              <td className={cn(TD, "text-text-primary")}>{r.coins}</td>
              <td className={cn(TD, r.positive > 0 ? "text-buy" : "text-text-muted")}>{r.positive}</td>
              <td className={cn(TD, "text-text-primary")}>{num(r.spread)}</td>
              <td className={cn(TD, "text-text-primary")}>{bps(r.edge)}</td>
              <td className={cn(TD, netColor(r.mk5))}>{bps(r.mk5)}</td>
              <td className={cn(TD, netColor(r.pre))}>{bps(r.pre)}</td>
              <td className={cn(TD, "text-text-muted")}>{num(r.fee, 0)}</td>
              <td className={cn(TD, "font-semibold", netColor(r.net5))}>{bps(r.net5)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}
