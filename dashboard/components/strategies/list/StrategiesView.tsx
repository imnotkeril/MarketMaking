/** The strategies page: feed state, commands, host limits, instances, disclaimer. */
"use client";

import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/Badge";
import { EmptyState } from "@/components/ui/EmptyState";
import { StatusDot, type StatusKind } from "@/components/ui/StatusDot";
import { useStFeed, useStStore } from "@/lib/stApi";
import { feedStatus, resultText, uptime, type StFeed } from "@/lib/stFormat";
import { cn } from "@/lib/utils";
import type { StCommandResult } from "@/types";
import { CommandDialog, type Command } from "./CommandDialog";
import { HostPanel } from "./HostPanel";
import { InstanceList } from "./InstanceList";

const FEED: Record<StFeed, { dot: StatusKind; label: string }> = {
  connecting: { dot: "neutral", label: "Connecting" },
  live: { dot: "ok", label: "Live" },
  stale: { dot: "warn", label: "Stale" },
  down: { dot: "down", label: "Host down" },
  no_api: { dot: "down", label: "No control API" },
};

/** What is wrong with the feed and what it means for the numbers below. */
const TROUBLE: Partial<Record<StFeed, string>> = {
  stale: "The strategy host is connected but sends no new state.",
  down: "The strategy host does not answer on :8087. Retrying every 3 seconds.",
  no_api: "The running strategy host is an older build without the control API. It needs the F3-22 build.",
};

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
      <button type="button" onClick={onClose} className="shrink-0 px-2 py-0.5 rounded-sm border border-bg-border text-text-secondary hover:bg-bg-tertiary">
        Dismiss
      </button>
    </div>
  );
}

export function StrategiesView() {
  useStFeed();
  const { state, lastMs, connected, failed, noApi } = useStStore();
  const now = useNow();
  const [command, setCommand] = useState<Command | null>(null);
  const [result, setResult] = useState<StCommandResult | null>(null);

  const feed = feedStatus({ lastMs, nowMs: now, connected, failed, noApi });
  const fresh = feed === "live";
  const trouble = TROUBLE[feed];

  return (
    <div className="h-full overflow-auto p-2 flex flex-col gap-2">
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 px-0.5">
        <h1 className="font-ui text-lg font-semibold text-text-primary">Strategies</h1>
        <Badge variant="info">Paper</Badge>
        <StatusDot status={FEED[feed].dot} label={FEED[feed].label} className="text-text-primary" />
        <div className="ml-auto flex gap-2">
          {(state?.host.killed ?? false) && (
            <button
              type="button"
              onClick={() => setCommand({ action: "clear_kill_all", id: null })}
              className="font-ui text-sm px-3 py-1.5 rounded-sm border border-warn/60 text-warn hover:bg-warn/20 transition-colors"
            >
              Clear kill all
            </button>
          )}
          <button
            type="button"
            onClick={() => setCommand({ action: "kill_all", id: null })}
            className="font-ui text-sm font-semibold px-3 py-1.5 rounded-sm border border-sell bg-sell/20 text-sell hover:bg-sell/30 transition-colors"
          >
            Kill all
          </button>
        </div>
      </header>

      <div role="status">{result && <Result result={result} onClose={() => setResult(null)} />}</div>

      {trouble && (
        <div role="alert" className="border-l-2 border-sell bg-sell/10 px-2.5 py-2 font-ui text-sm text-text-primary">
          <p>{trouble}</p>
          {state && lastMs !== null && <p>Everything below is {uptime((now - lastMs) / 1000)} old and may be wrong.</p>}
          {feed !== "no_api" && <p className="text-text-secondary">If commands do not get through either, create the file config/KILL: a running host kills every instance within a second.</p>}
        </div>
      )}

      {state ? (
        <div className={cn("flex flex-col gap-2", !fresh && "opacity-60")}>
          <HostPanel host={state.host} instances={state.instances} />
          <InstanceList state={state} fresh={fresh} onCommand={setCommand} />
        </div>
      ) : (
        feed === "connecting" && <EmptyState label="Waiting for the strategy host on :8087" className="h-auto py-16 text-sm" />
      )}

      <footer className="mt-auto px-0.5 py-1 font-ui text-sm text-text-secondary">
        Paper trading only: fills are simulated on live public market data and no order reaches an exchange. For research, not investment advice. Simulated results do not
        predict real ones.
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
