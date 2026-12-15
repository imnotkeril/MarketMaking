/**
 * The strategy instances: a table on wide screens, cards below 1280 px, so that
 * the kill button never scrolls out of sight. Both show the same cells.
 */
"use client";

import Link from "next/link";
import { Badge } from "@/components/ui/Badge";
import { ProgressBar } from "@/components/ui/ProgressBar";
import {
  ACTION_LABEL,
  ageS,
  dataHealth,
  instrumentShort,
  knownEquity,
  lossUsedPct,
  money,
  openPositions,
  price,
  quantity,
  reasons,
  rowActions,
  signedMoney,
  stateBadges,
  uptime,
  type StTone,
} from "@/lib/stFormat";
import { cn, pnlColor } from "@/lib/utils";
import type { Command } from "./CommandDialog";
import type { StAction, StInstance, StState } from "@/types";

const TEXT: Record<StTone, string> = { buy: "text-buy", sell: "text-sell", warn: "text-warn", info: "text-info", neutral: "text-text-secondary" };
const NOTE = "text-xs text-text-secondary";

function Name({ i }: { i: StInstance }) {
  return (
    <>
      <Link href={`/strategies/${encodeURIComponent(i.id)}`} className="text-text-primary font-semibold underline decoration-text-muted underline-offset-2 hover:text-info hover:decoration-info">
        {i.id}
      </Link>
      <div className={NOTE}>
        {i.strategy}
        {i.lifecycle !== "" && i.lifecycle !== "paper" && `, ${i.lifecycle}`}
      </div>
      <div className={NOTE}>{i.instruments.map(instrumentShort).join(", ")}</div>
    </>
  );
}

function State({ i }: { i: StInstance }) {
  const why = reasons(i);
  return (
    <>
      <div className="flex flex-wrap gap-1">
        {stateBadges(i).map((b) => (
          <Badge key={b.label} variant={b.tone}>
            {b.label}
          </Badge>
        ))}
      </div>
      {why.map((r) => (
        <div key={r} className="mt-1 font-ui text-xs text-text-primary break-words">
          {r}
        </div>
      ))}
      {!i.alive && (
        <div className="mt-1 font-ui text-xs text-text-secondary">
          {i.desired_state === "stopped" ? "Stopped by the owner." : "Not running. Unless it only waits for its venue, it comes back with the next start of the host."}
        </div>
      )}
    </>
  );
}

function Position({ i }: { i: StInstance }) {
  const open = openPositions(i.positions);
  if (open.length === 0) return i.alive ? <span className="text-text-secondary">flat</span> : <span title="Without a task the host reports no position">not reported</span>;
  return (
    <>
      {open.map((p) => (
        <div key={p.instrument}>
          <span className={p.qty > 0 ? "text-buy" : "text-sell"}>
            {p.qty > 0 ? "long" : "short"} {quantity(Math.abs(p.qty))}
          </span>{" "}
          <span className={NOTE}>
            {open.length > 1 && `${instrumentShort(p.instrument)} `}@ {price(p.avg_entry)}
          </span>
        </div>
      ))}
      <div className={NOTE}>{i.alive ? `open P&L ${signedMoney(i.unrealized)}` : "last known, not valued"}</div>
    </>
  );
}

function Equity({ i }: { i: StInstance }) {
  const equity = knownEquity(i);
  return (
    <>
      <div>{money(equity)}</div>
      <div className={NOTE}>{i.alive || equity === null ? `deposit ${money(i.deposit, 0)}` : "last known"}</div>
    </>
  );
}

function DayPnl({ i }: { i: StInstance }) {
  const used = lossUsedPct(i.day_pnl, i.day_loss_limit);
  return (
    <>
      <div className={i.day_pnl === null ? undefined : pnlColor(i.day_pnl)}>{signedMoney(i.day_pnl)}</div>
      {used !== null && <ProgressBar pct={used} className="my-1" />}
      {i.day_loss_limit !== null && <div className={NOTE}>limit {money(-i.day_loss_limit)}</div>}
    </>
  );
}

/** Against the deposit, so it counts every day since the first start. */
function TotalPnl({ equity, deposit }: { equity: number | null; deposit: number }) {
  if (equity === null) return <span>–</span>;
  const pnl = equity - deposit;
  return <span className={pnlColor(pnl)}>{signedMoney(pnl)}</span>;
}

function Health({ i, hostNow }: { i: StInstance; hostNow: string }) {
  const h = dataHealth(i, hostNow);
  return (
    <>
      <div className={TEXT[h.tone]}>{h.label}</div>
      {i.alive && (
        <div className={NOTE} title="Since this start: times an instrument went stale, and times the instance fell behind the feed">
          {i.stale_events} stale, {i.lags} lags
        </div>
      )}
    </>
  );
}

const TONE: Partial<Record<StAction, string>> = {
  kill: "border-sell/60 text-sell hover:bg-sell/20",
  clear_kill: "border-warn/60 text-warn hover:bg-warn/20",
};

function Actions({ i, fresh, onCommand }: { i: StInstance; fresh: boolean; onCommand: (c: Command) => void }) {
  return (
    <div className="flex justify-end gap-1.5">
      {rowActions(i, fresh).map((action) => (
        <button
          key={action}
          type="button"
          aria-label={`${ACTION_LABEL[action]} ${i.id}`}
          onClick={() => onCommand({ action, id: i.id })}
          className={cn("font-ui text-sm px-2 py-1 rounded-sm border transition-colors whitespace-nowrap", TONE[action] ?? "border-bg-border text-text-primary hover:bg-bg-tertiary")}
        >
          {ACTION_LABEL[action]}
        </button>
      ))}
    </div>
  );
}

interface Column {
  label: string;
  title?: string;
  right?: boolean;
  cell: (i: StInstance, hostNow: string) => React.ReactNode;
}

const COLUMNS: Column[] = [
  { label: "Uptime", right: true, cell: (i, now) => (i.alive ? uptime(ageS(i.started_at, now)) : "–") },
  { label: "Position", right: true, cell: (i) => <Position i={i} /> },
  { label: "Equity", right: true, cell: (i) => <Equity i={i} /> },
  { label: "Day P&L", title: "Since 00:00 UTC. The loss limit locks the instance for the day.", right: true, cell: (i) => <DayPnl i={i} /> },
  { label: "P&L, own fees", title: "Equity minus deposit, at the fee tier of the instance's config", right: true, cell: (i) => <TotalPnl equity={knownEquity(i)} deposit={i.deposit} /> },
  { label: "P&L, retail fees", title: "The same fills at retail fees, at most a minute old", right: true, cell: (i) => <TotalPnl equity={i.equity_retail} deposit={i.deposit} /> },
  { label: "Fills, last hour", right: true, cell: (i) => i.fills_1h ?? "–" },
  { label: "Data health", right: true, cell: (i, now) => <Health i={i} hostNow={now} /> },
];

export function InstanceList({ state, fresh, onCommand }: { state: StState; fresh: boolean; onCommand: (c: Command) => void }) {
  const now = state.host.updated_at;
  // Old figures fade, the commands never do: they must not look disabled.
  const faded = !fresh && "opacity-60";
  if (state.instances.length === 0) {
    return (
      <section className="panel h-auto shrink-0">
        <p className="py-8 px-4 text-center font-ui text-sm text-text-secondary">
          No strategy instance is configured. Add one file per instance in config/strategies and restart the strategy host.
        </p>
      </section>
    );
  }
  return (
    <section className="panel h-auto shrink-0" aria-label="Strategy instances">
      <div className="panel-header">
        <h2 className="panel-title">Instances</h2>
      </div>
      <div className="hidden xl:block overflow-x-auto">
        <table className="w-full font-data text-sm border-collapse">
          <thead className="text-left text-text-secondary font-ui text-xs">
            <tr>
              <th className="font-normal px-2 py-1">Instance</th>
              <th className="font-normal px-2 py-1">State</th>
              {COLUMNS.map((c) => (
                <th key={c.label} title={c.title} className={cn("font-normal px-2 py-1", c.right && "text-right")}>
                  {c.label}
                </th>
              ))}
              <th className="px-2 py-1">
                <span className="sr-only">Commands</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {state.instances.map((i) => (
              <tr key={i.id} className="border-t border-bg-border align-top">
                <td className={cn("px-2 py-2", faded)}>
                  <Name i={i} />
                </td>
                <td className={cn("px-2 py-2 max-w-[220px]", faded)}>
                  <State i={i} />
                </td>
                {COLUMNS.map((c) => (
                  <td key={c.label} className={cn("px-2 py-2", c.right && "text-right whitespace-nowrap", faded)}>
                    {c.cell(i, now)}
                  </td>
                ))}
                <td className="px-2 py-2">
                  <Actions i={i} fresh={fresh} onCommand={onCommand} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <ul className="xl:hidden">
        {state.instances.map((i) => (
          <li key={i.id} className="border-t border-bg-border p-2.5 font-data text-sm">
            <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
              <div className={cn(faded)}>
                <Name i={i} />
              </div>
              <div className={cn("flex-1 min-w-[180px]", faded)}>
                <State i={i} />
              </div>
              <Actions i={i} fresh={fresh} onCommand={onCommand} />
            </div>
            <dl className={cn("mt-2.5 grid grid-cols-2 sm:grid-cols-4 gap-x-4 gap-y-2.5", faded)}>
              {COLUMNS.map((c) => (
                <div key={c.label} title={c.title}>
                  <dt className="font-ui text-xs text-text-secondary">{c.label}</dt>
                  <dd>{c.cell(i, now)}</dd>
                </div>
              ))}
            </dl>
          </li>
        ))}
      </ul>
    </section>
  );
}
