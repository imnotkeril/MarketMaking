/** The figures of one instance: key numbers, P&L split, markouts. */
"use client";

import { ProgressBar } from "@/components/ui/ProgressBar";
import { ageS, dataHealth, instrumentShort, knownEquity, lossUsedPct, money, openPositions, price, quantity, signedBps, signedMoney, uptime } from "@/lib/stFormat";
import { cn, pnlColor } from "@/lib/utils";
import type { StInstance, StReport } from "@/types";
import { markoutRows, num, pnlSplit } from "./model";
import { Diverging, Note, Panel, TEXT } from "./parts";

function Figure({ label, title, note, children }: { label: string; title?: string; note?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="min-w-0" title={title}>
      <dt className="font-ui text-sm text-text-secondary">{label}</dt>
      <dd className="font-data text-base text-text-primary">{children}</dd>
      {note && <dd className="font-data text-xs text-text-secondary">{note}</dd>}
    </div>
  );
}

function Money({ value }: { value: number | null }) {
  return <span className={value === null ? undefined : pnlColor(value)}>{signedMoney(value)}</span>;
}

function Positions({ i }: { i: StInstance }) {
  const open = openPositions(i.positions);
  if (open.length === 0) return <span className="text-text-secondary">{i.alive ? "flat" : "not reported"}</span>;
  const many = open.length > 1;
  return (
    <>
      {open.map((p) => (
        <span key={p.instrument} className={cn("block", many && "text-sm")}>
          <span className={p.qty > 0 ? "text-buy" : "text-sell"}>
            {p.qty > 0 ? "long" : "short"} {quantity(Math.abs(p.qty))}
          </span>
          <span className="block text-xs text-text-secondary" title={p.instrument}>
            {many && `${instrumentShort(p.instrument)} `}@ {price(p.avg_entry)}
          </span>
        </span>
      ))}
    </>
  );
}

/** `hostNow`: host time of the same message. */
export function KeyFigures({ i, hostNow }: { i: StInstance; hostNow: string }) {
  const equity = knownEquity(i);
  const used = lossUsedPct(i.day_pnl, i.day_loss_limit);
  const health = dataHealth(i, hostNow);
  const held = openPositions(i.positions).length > 0;
  return (
    <section className="panel h-auto shrink-0" aria-label="Key figures">
      <dl className="grid grid-cols-2 gap-x-6 gap-y-3 p-2.5 sm:grid-cols-4 xl:grid-cols-8">
        <Figure label="Equity" note={i.alive || equity === null ? `deposit ${money(i.deposit, 0)}` : "last known"}>
          {money(equity)}
        </Figure>
        <Figure
          label="Day P&L"
          title="Since 00:00 UTC. The loss limit locks the instance for the day."
          note={i.day_loss_limit === null ? undefined : `limit ${money(-i.day_loss_limit)}`}
        >
          <Money value={i.day_pnl} />
          {used !== null && <ProgressBar pct={used} className="my-1" />}
        </Figure>
        <Figure label="P&L, own fees" title="Equity minus deposit, at the fee tier of this instance">
          <Money value={equity === null ? null : equity - i.deposit} />
        </Figure>
        <Figure label="P&L, retail fees" title="The same fills at retail fees, at most a minute old">
          <Money value={i.equity_retail === null ? null : i.equity_retail - i.deposit} />
        </Figure>
        <Figure label="Position" note={!held ? undefined : i.alive ? `open P&L ${signedMoney(i.unrealized)}` : "last known, not valued"}>
          <Positions i={i} />
        </Figure>
        <Figure label="Fills, last hour" note={i.alive ? `${i.fills} since this start` : undefined}>
          {i.fills_1h ?? "–"}
        </Figure>
        <Figure label="Uptime" note={i.generation === 0 ? "never started" : `start no. ${i.generation}`}>
          {i.alive ? uptime(ageS(i.started_at, hostNow)) : "–"}
        </Figure>
        <Figure
          label="Data health"
          title="Since this start: times an instrument went stale, times the instance fell behind the feed, orders that were refused"
          note={i.alive ? `${i.stale_events} stale, ${i.lags} lags, ${i.refused} refused` : undefined}
        >
          <span className={TEXT[health.tone]}>{health.label}</span>
        </Figure>
      </dl>
    </section>
  );
}

interface ReportProps {
  report: StReport | null;
  loading: boolean;
  error: string | null;
  className?: string;
}

function Missing({ loading, error }: Omit<ReportProps, "report">) {
  if (loading) return <Note>Loading</Note>;
  return error ? <Note tone="warn">{error}</Note> : <Note>No statistics of this instance are stored yet.</Note>;
}

export function PnlSplit({ report, loading, error, className }: ReportProps) {
  const parts = report ? pnlSplit(report) : [];
  const total = { label: "P&L", hint: "Equity change since the deposit, the sum of the parts above", usd: num(report?.pnl) };
  const max = Math.max(0, ...[...parts, total].map((r) => Math.abs(r.usd ?? 0)));
  const makers = report && report.fills > 0 ? (report.maker_fills / report.fills) * 100 : null;
  return (
    <Panel title="P&L split" className={className} footer={report && `Since the deposit, over ${(num(report.hours) ?? 0).toFixed(1)} h of trading. At most a minute old.`}>
      {!report ? (
        <Missing loading={loading} error={error} />
      ) : (
        <>
          <dl className="flex flex-col gap-1.5">
            {[...parts, total].map((r) => (
              <div key={r.label} title={r.hint} className={cn("flex items-center gap-2", r === total && "border-t border-bg-border pt-2 font-semibold")}>
                <dt className="w-[88px] shrink-0 font-ui text-sm text-text-secondary">{r.label}</dt>
                <Diverging value={r.usd} max={max} />
                <dd className={cn("w-[88px] shrink-0 text-right font-data text-sm", pnlColor(r.usd ?? 0))}>{signedMoney(r.usd)}</dd>
              </div>
            ))}
          </dl>
          <dl className="mt-3 grid grid-cols-2 gap-x-4 gap-y-2 border-t border-bg-border pt-2">
            <Figure label="Deepest drawdown" note={`${((num(report.max_drawdown_pct) ?? 0) * 100).toFixed(2)}% of the peak`}>
              {money(num(report.max_drawdown))}
            </Figure>
            <Figure label="Maker share" note={`of ${report.fills.toLocaleString("en-US")} fills`}>
              {makers === null ? "–" : `${makers.toFixed(1)}%`}
            </Figure>
            <Figure label="Orders per hour">{(num(report.orders_per_hour) ?? 0).toFixed(1)}</Figure>
            <Figure label="Refused per hour">{(num(report.refused_per_hour) ?? 0).toFixed(1)}</Figure>
          </dl>
        </>
      )}
    </Panel>
  );
}

export function Markouts({ report, loading, error, className }: ReportProps) {
  const rows = markoutRows(report?.markouts);
  const max = Math.max(0, ...rows.map((r) => Math.abs(r.bps ?? 0)));
  return (
    <Panel title="Markouts" className={className} footer="The mid after a maker fill, against the price of the fill. Positive: it moved our way.">
      {!report ? (
        <Missing loading={loading} error={error} />
      ) : rows.length === 0 ? (
        <Note>{report.fills === 0 ? "No fills yet." : "No maker fills yet. Taker fills have no markout."}</Note>
      ) : (
        <dl className="flex flex-col gap-2.5">
          {rows.map((r) => (
            <div key={r.seconds}>
              <div className="flex items-center gap-2">
                <dt className="w-[68px] shrink-0 font-ui text-sm text-text-secondary">after {r.seconds} s</dt>
                <Diverging value={r.bps} max={max} />
                <dd className={cn("w-[84px] shrink-0 text-right font-data text-sm", pnlColor(r.bps ?? 0))}>{signedBps(r.bps)}</dd>
              </div>
              <dd className="text-right font-data text-xs text-text-secondary">
                {signedMoney(r.usd)} over {r.fills.toLocaleString("en-US")} fills
              </dd>
            </div>
          ))}
        </dl>
      )}
    </Panel>
  );
}
