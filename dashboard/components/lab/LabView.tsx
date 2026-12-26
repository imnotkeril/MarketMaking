/** The lab page `/lab`: leaderboard, registered-but-unevaluated hypotheses, and the empty / stale / down states. */
"use client";

import Link from "next/link";
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/Badge";
import { StatusDot, type StatusKind } from "@/components/ui/StatusDot";
import { useLabBoard, useLabRead } from "@/lib/labApi";
import { STALE_DAYS, feedStatus, newestEvaluation, utcShort, type LabFeed } from "@/lib/labFormat";
import type { LabHypothesis, LabPage } from "@/types/lab";
import { Banner, BoardPowerNote, Disclaimer, ViewTabs } from "./LabParts";
import { Leaderboard, detailHref, firstLine } from "./Leaderboard";
import { SignalsView } from "./SignalsView";

const FEED: Record<LabFeed, { dot: StatusKind; label: string }> = {
  loading: { dot: "neutral", label: "Loading" },
  ok: { dot: "ok", label: "Up to date" },
  empty: { dot: "neutral", label: "Nothing evaluated yet" },
  stale: { dot: "warn", label: "Stale" },
  down: { dot: "down", label: "API down" },
  no_api: { dot: "down", label: "No lab API" },
};

function useNow(everyMs: number): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), everyMs);
    return () => window.clearInterval(t);
  }, [everyMs]);
  return now;
}

const STEPS: { cmd: string; text: string }[] = [
  { cmd: "lab new", text: "register a hypothesis: statement, data, rules, parameter grid and what it is exposed to. It is frozen by its first run." },
  { cmd: "lab run", text: "replay it over recorded market data, fold by fold, with fees, latency and queue rules applied." },
  { cmd: "lab eval", text: "score it out of sample: net bps with a confidence interval, deflated Sharpe, overfitting probability. This writes the verdict." },
];

function EmptyBoard({ registered }: { registered: number | null }) {
  return (
    <section className="rounded-sm border border-bg-border bg-bg-secondary px-4 py-6">
      <h2 className="font-ui text-lg font-semibold text-text-primary">Nothing has been evaluated yet</h2>
      <p className="mt-1 max-w-3xl font-ui text-sm text-text-secondary">
        The lab tests trading ideas against recorded market data before any of them gets near a strategy. A hypothesis appears on this board only after it has been replayed and
        scored out of sample. Until then, no result exists and none is shown.
        {registered !== null && registered > 0 && ` ${registered} hypothes${registered === 1 ? "is is" : "es are"} registered and waiting for a run (below).`}
      </p>
      <ol className="mt-4 grid max-w-4xl gap-2 sm:grid-cols-3">
        {STEPS.map((s, i) => (
          <li key={s.cmd} className="rounded-sm border border-bg-border bg-bg-primary/50 p-2.5">
            <span className="font-data text-xs uppercase tracking-wider text-text-muted">Step {i + 1}</span>
            <p className="font-data text-sm font-semibold text-info">python -m {s.cmd}</p>
            <p className="mt-1 font-ui text-sm text-text-secondary">{s.text}</p>
          </li>
        ))}
      </ol>
      <p className="mt-4 max-w-3xl font-ui text-sm text-text-secondary">
        Verdicts are strict on purpose: <span className="text-buy">evidence</span> needs the whole confidence interval above zero after fees and a deflated Sharpe that survives the
        number of ideas tried; <span className="text-warn">no evidence</span> is the usual honest answer; <span className="text-sell">negative</span> means the interval is below zero.
      </p>
    </section>
  );
}

function Unevaluated({ items }: { items: LabHypothesis[] }) {
  if (items.length === 0) return null;
  return (
    <section>
      <h2 className="px-0.5 pb-1 font-ui text-xs font-semibold uppercase tracking-wide text-text-secondary">Registered, not evaluated ({items.length})</h2>
      <ul className="divide-y divide-bg-border/60 rounded-sm border border-bg-border bg-bg-secondary">
        {items.map((h) => (
          <li key={`${h.id}@${h.version}`} className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 px-2.5 py-1.5">
            <Link href={detailHref(h.id, h.version)} className="font-data text-sm font-semibold text-info hover:underline">
              {h.id} v{h.version}
            </Link>
            <span className="font-data text-xs text-text-muted">{h.family}</span>
            <span className="min-w-0 flex-1 basis-64 truncate font-ui text-sm text-text-secondary">{firstLine(h.statement)}</span>
            <span className="font-data text-xs text-text-muted">
              {h.runs} run{h.runs === 1 ? "" : "s"} · {h.trials.hypothesis} set{h.trials.hypothesis === 1 ? "" : "s"}
            </span>
            {h.frozen && <Badge variant="neutral">frozen</Badge>}
          </li>
        ))}
      </ul>
    </section>
  );
}

const TABS = [
  { key: "board", href: "/lab", text: "Board" },
  { key: "signals", href: "/lab?view=signals", text: "Signals" },
];

export function LabView({ view }: { view?: string }) {
  if (view !== "signals") return <BoardView />;
  return (
    <div className="h-full overflow-auto p-2 flex flex-col gap-2">
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 px-0.5">
        <h1 className="font-ui text-lg font-semibold text-text-primary">Lab</h1>
        <Badge variant="info">Research</Badge>
        <ViewTabs label="Lab views" tabs={TABS} active="signals" />
      </header>
      <SignalsView />
      <Disclaimer />
    </div>
  );
}

function BoardView() {
  const board = useLabBoard();
  const registered = useLabRead<LabPage<LabHypothesis>>("/api/lab/hypotheses?limit=200", 60_000);
  const now = useNow(30_000);

  const items = board.data?.items ?? [];
  const newest = newestEvaluation(items);
  const feed = feedStatus({ status: board.status, loading: board.loading, total: board.data ? board.data.total : null, newestEvaluatedAt: newest, nowMs: now });
  const waiting = (registered.data?.items ?? []).filter((h) => h.verdict === null);
  const fresh = feed === "ok";
  const lastGood = board.okMs;

  return (
    <div className="h-full overflow-auto p-2 flex flex-col gap-2">
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 px-0.5">
        <h1 className="font-ui text-lg font-semibold text-text-primary">Lab</h1>
        <Badge variant="info">Research</Badge>
        <ViewTabs label="Lab views" tabs={TABS} active="board" />
        <StatusDot status={FEED[feed].dot} label={FEED[feed].label} className="text-text-primary" />
        {board.data && <span className="font-data text-xs text-text-muted">{board.data.total} on the board{newest ? ` · newest evaluation ${utcShort(newest)} UTC` : ""}</span>}
      </header>

      {feed === "down" && (
        <Banner tone="sell">
          <p>{board.status === 0 || !board.error ? "The bot API does not answer." : board.error} Retrying every 30 seconds.</p>
          {board.data && lastGood !== null && <p>The board below is the last answer from {utcShort(new Date(lastGood).toISOString())} UTC and may be out of date.</p>}
        </Banner>
      )}
      {feed === "no_api" && (
        <Banner tone="warn">
          <p>The running bot has no lab API yet (it answers 404). The lab read API arrived with F4-07: it is live after the next bot rebuild.</p>
        </Banner>
      )}
      {feed === "stale" && (
        <Banner tone="warn">
          <p>The newest evaluation on the board is older than {STALE_DAYS} days ({utcShort(newest)} UTC). Numbers below describe old data and later trials may have changed their meaning.</p>
        </Banner>
      )}

      {feed === "loading" && <p className="py-16 text-center font-ui text-sm text-text-secondary">Reading the lab board from the bot API</p>}

      {feed === "empty" && <EmptyBoard registered={registered.data ? registered.data.total : null} />}

      {items.length > 0 && feed !== "no_api" && (
        <>
          <BoardPowerNote />
          <Leaderboard rows={items} fresh={fresh} />
        </>
      )}

      {feed !== "no_api" && feed !== "loading" && <Unevaluated items={waiting} />}

      <Disclaimer />
    </div>
  );
}
