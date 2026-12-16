/**
 * Page of one strategy instance. The state (1 Hz) comes over the feed of the
 * strategies list; config, snapshot, report and history are read over REST.
 */
"use client";

import { useEffect, useMemo, useState } from "react";
import Link from "next/link";
import { Badge } from "@/components/ui/Badge";
import { StatusDot, type StatusKind } from "@/components/ui/StatusDot";
import { CommandDialog, type Command } from "@/components/strategies/list/CommandDialog";
import { instancePath, useStFeed, useStRead, useStStore } from "@/lib/stApi";
import { ACTION_LABEL, feedStatus, instrumentShort, reasons, resultText, rowActions, stateBadges, uptime, type StFeed } from "@/lib/stFormat";
import { cn } from "@/lib/utils";
import type { StAction, StCommandResult, StInstance, StInstanceDetail, StOrder, StPage, StStrategy } from "@/types";
import { ParamsPanel, StatePanel } from "./ConfigPanels";
import { EquityPanel } from "./EquityPanel";
import { KeyFigures, Markouts, PnlSplit } from "./figures";
import { cvdView, isOpen, paramRows, type PriceLevel } from "./model";
import { Note } from "./parts";
import { PricePanel } from "./PricePanel";
import { StrategyPanel } from "./StrategyPanel";
import { History, OpenOrders } from "./tables";

const DETAIL_MS = 10_000;
const STRATEGIES_MS = 60_000;
const ORDERS_MS = 5_000;
const FEW_ORDERS = 200;
/** The most the API gives at once. */
const MANY_ORDERS = 1_000;

const FEED: Record<StFeed, { dot: StatusKind; label: string; trouble?: string }> = {
  connecting: { dot: "neutral", label: "Connecting" },
  live: { dot: "ok", label: "Live" },
  stale: { dot: "warn", label: "Stale", trouble: "The strategy host is connected but sends no new state." },
  down: { dot: "down", label: "Host down", trouble: "The strategy host does not answer on :8087. Retrying every 3 seconds." },
  no_api: { dot: "down", label: "No control API", trouble: "The running strategy host is an older build without the control API." },
};

const TONE: Partial<Record<StAction, string>> = {
  kill: "border-sell bg-sell/20 font-semibold text-sell hover:bg-sell/30",
  clear_kill: "border-warn/60 text-warn hover:bg-warn/20",
};

const NO_LEVELS: PriceLevel[] = [];
const NO_ORDERS: StOrder[] = [];

function useNow(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(t);
  }, []);
  return now;
}

function Result({ result, onClose }: { result: StCommandResult; onClose: () => void }) {
  const { title, message, note } = resultText(result);
  return (
    <div className={cn("flex items-start justify-between gap-3 border-l-2 bg-bg-secondary px-2.5 py-2 font-ui text-sm", note ? "border-warn" : "border-info")}>
      <div>
        <p className="font-semibold text-text-primary">{title}</p>
        <p className="text-text-secondary">Host: {message}</p>
        {note && <p className="text-warn">{note}</p>}
      </div>
      <button type="button" onClick={onClose} className="shrink-0 rounded-sm border border-bg-border px-2 py-0.5 text-text-secondary hover:bg-bg-tertiary">
        Dismiss
      </button>
    </div>
  );
}

/** Why it does not trade, in the words of the host. */
function Halt({ i }: { i: StInstance }) {
  const why = reasons(i);
  if (why.length === 0 && i.alive) return null;
  return (
    <div className={cn("border-l-2 px-2.5 py-2 font-ui text-sm text-text-primary", i.killed ? "border-sell bg-sell/10" : "border-warn bg-warn/10")}>
      {why.map((r) => (
        <p key={r}>{r}</p>
      ))}
      {!i.alive && (
        <p className={cn(why.length > 0 && "text-text-secondary")}>
          {i.desired_state === "stopped" ? "Stopped by the owner. Everything below is the last stored state." : "Not running. Everything below is the last stored state."}
        </p>
      )}
    </div>
  );
}

export function InstanceView({ id }: { id: string }) {
  useStFeed();
  const { state, lastMs, connected, failed, noApi } = useStStore();
  const now = useNow();
  const [command, setCommand] = useState<Command | null>(null);
  const [result, setResult] = useState<StCommandResult | null>(null);
  const [searched, setSearched] = useState(FEW_ORDERS);

  const detail = useStRead<StInstanceDetail>(instancePath(id), DETAIL_MS);
  const strategies = useStRead<StStrategy[]>("/strategies", STRATEGIES_MS);
  const stored = useStRead<StPage<StOrder>>(`${instancePath(id)}/orders?limit=${searched}`, ORDERS_MS);

  const i = state?.instances.find((x) => x.id === id) ?? detail.data?.instance ?? null;
  const hostNow = state?.host.updated_at ?? null;
  const feed = feedStatus({ lastMs, nowMs: now, connected, failed, noApi });
  const fresh = feed === "live";
  const trouble = FEED[feed].trouble;

  const config = detail.data?.config ?? null;
  const strategy = strategies.data?.find((s) => s.name === i?.strategy) ?? null;
  const params = useMemo(() => paramRows(config?.params ?? {}, strategy?.params_schema), [config, strategy]);
  const effective = useMemo(() => Object.fromEntries(params.map((p) => [p.name, p.value])), [params]);
  const orders = useMemo(() => stored.data?.items.filter(isOpen) ?? NO_ORDERS, [stored.data]);
  const snapshot = detail.data?.snapshot ?? null;
  const levels = useMemo(() => cvdView(snapshot)?.levels ?? NO_LEVELS, [snapshot]);

  const report = { report: detail.data?.report ?? null, loading: detail.loading, error: detail.error };
  const view = { snapshot, at: detail.data?.snapshot_at ?? null, hostNow, loading: detail.loading, error: detail.error };
  const unknown = detail.status === 404 && state !== null && !state.instances.some((x) => x.id === id);

  return (
    <div className="flex h-full flex-col gap-2 overflow-auto p-2">
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 px-0.5">
        <Link href="/strategies" className="rounded-sm font-ui text-sm text-info hover:underline">
          Strategies
        </Link>
        <span aria-hidden className="text-text-secondary">
          /
        </span>
        <h1 className="font-data text-lg font-semibold text-text-primary">{id}</h1>
        <Badge variant="info">Paper</Badge>
        {i && (
          <span className={cn("flex gap-1", !fresh && "opacity-60")}>
            {stateBadges(i).map((b) => (
              <Badge key={b.label} variant={b.tone}>
                {b.label}
              </Badge>
            ))}
          </span>
        )}
        <StatusDot status={FEED[feed].dot} label={FEED[feed].label} className="text-text-primary" />
        {i && (
          <div className="ml-auto flex gap-2">
            {rowActions(i, fresh).map((action) => (
              <button
                key={action}
                type="button"
                onClick={() => setCommand({ action, id })}
                className={cn("rounded-sm border px-3 py-1.5 font-ui text-sm transition-colors", TONE[action] ?? "border-bg-border text-text-primary hover:bg-bg-tertiary")}
              >
                {ACTION_LABEL[action]}
              </button>
            ))}
          </div>
        )}
      </header>

      {i && (
        <p className="px-0.5 font-ui text-sm text-text-secondary">
          <span className="font-data text-text-primary">{i.strategy}</span>
          {strategy && `: ${strategy.description}`} {i.instruments.map((x) => `${instrumentShort(x)} on ${x.split(":")[0]}`).join(", ")}
          {i.lifecycle !== "" && i.lifecycle !== "paper" && `. Lifecycle: ${i.lifecycle}`}
        </p>
      )}

      <div role="status">{result && <Result result={result} onClose={() => setResult(null)} />}</div>

      {trouble && (
        <div role="alert" className="border-l-2 border-sell bg-sell/10 px-2.5 py-2 font-ui text-sm text-text-primary">
          <p>{trouble}</p>
          {lastMs !== null && <p>The figures below are {uptime((now - lastMs) / 1000)} old and may be wrong.</p>}
          {feed !== "no_api" && <p className="text-text-secondary">If commands do not get through either, create the file config/KILL: a running host kills every instance within a second.</p>}
        </div>
      )}

      {unknown ? (
        <section className="panel h-auto shrink-0">
          <Note>
            <span>
              The strategy host has no instance named {id}.{" "}
              <Link href="/strategies" className="text-info hover:underline">
                Show all instances
              </Link>
            </span>
          </Note>
        </section>
      ) : !i ? (
        !trouble && <Note tone={detail.error ? "warn" : "neutral"}>{detail.error ?? "Waiting for the strategy host on :8087"}</Note>
      ) : (
        <>
          <Halt i={i} />
          <div className={cn("shrink-0", !fresh && "opacity-60")}>
            <KeyFigures i={i} hostNow={hostNow ?? i.updated_at} />
          </div>
          <div className="grid shrink-0 grid-cols-1 gap-2 md:grid-cols-2 xl:grid-cols-3">
            <PricePanel i={i} orders={orders} levels={levels} className="md:col-span-2" />
            <StrategyPanel {...view} params={effective} />
            <PnlSplit {...report} />
            <EquityPanel id={id} deposit={i.deposit} hostNow={hostNow} className="md:col-span-2" />
            <OpenOrders
              orders={orders}
              expected={i.open_orders}
              searched={searched}
              onMore={searched < MANY_ORDERS && stored.data?.next != null ? () => setSearched(MANY_ORDERS) : null}
              loading={stored.loading}
              error={stored.error}
              className="md:col-span-2"
            />
            <Markouts {...report} className="md:col-span-2 xl:col-span-1" />
            <History id={id} className="md:col-span-2 xl:col-span-3" />
            <ParamsPanel rows={params} config={config} hash={i.params_hash || null} loading={detail.loading} error={detail.error} className="xl:col-span-2" />
            <StatePanel {...view} />
          </div>
        </>
      )}

      <footer className="mt-auto px-0.5 py-1 font-ui text-sm text-text-secondary">
        Paper trading only: fills are simulated on live public market data and no order reaches an exchange. For research, not investment advice. Simulated results do not
        predict real ones. All times are UTC.
      </footer>

      {command && (
        <CommandDialog
          command={command}
          onClose={() => setCommand(null)}
          onDone={(r) => {
            setResult(r);
            setCommand(null);
          }}
        />
      )}
    </div>
  );
}
