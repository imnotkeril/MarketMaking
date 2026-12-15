/** Parameters, limits and the rest of the config (read-only), and the snapshot of any strategy as plain fields. */
"use client";

import { useState } from "react";
import { Badge } from "@/components/ui/Badge";
import { ageS, uptime } from "@/lib/stFormat";
import type { StInstanceDetail } from "@/types";
import { isObject, plain, type ParamRow } from "./model";
import { Line, Note, Panel } from "./parts";

/** Longer lists are cut: a pair keeps 480 closes. */
const MAX_ITEMS = 50;
const MAX_DEPTH = 6;

function size(v: object): string {
  const n = Array.isArray(v) ? v.length : Object.keys(v).length;
  return Array.isArray(v) ? `${n} ${n === 1 ? "item" : "items"}` : `${n} ${n === 1 ? "field" : "fields"}`;
}

/** Nested values are closed and only rendered once they are opened. */
function Nested({ name, value, depth }: { name: string; value: object; depth: number }) {
  const [open, setOpen] = useState(false);
  return (
    <details onToggle={(e) => setOpen(e.currentTarget.open)} className="py-0.5">
      <summary className="cursor-pointer font-ui text-sm text-text-secondary hover:text-text-primary">
        {name} <span className="font-data text-xs">({size(value)})</span>
      </summary>
      {open && (
        <div className="ml-1.5 border-l border-bg-border pl-2.5">{depth < MAX_DEPTH ? <Fields value={value} depth={depth + 1} /> : <p className="font-data text-xs [overflow-wrap:anywhere]">{plain(value)}</p>}</div>
      )}
    </details>
  );
}

/** Any JSON value: what is simple as a line, what is nested to be opened. */
export function Fields({ value, depth = 0 }: { value: unknown; depth?: number }) {
  if (!isObject(value) && !Array.isArray(value)) return <p className="font-data text-sm">{plain(value)}</p>;
  const entries = Object.entries(value);
  if (entries.length === 0) return <p className="font-ui text-sm text-text-secondary">empty</p>;
  return (
    <>
      {entries.slice(0, MAX_ITEMS).map(([name, v]) => {
        const label = Array.isArray(value) ? `${Number(name) + 1}.` : name.replace(/_/g, " ");
        return typeof v === "object" && v !== null && Object.keys(v).length > 0 ? (
          <Nested key={name} name={label} value={v} depth={depth} />
        ) : (
          <dl key={name}>
            <Line label={label}>
              <span className="[overflow-wrap:anywhere]">{plain(v)}</span>
            </Line>
          </dl>
        );
      })}
      {entries.length > MAX_ITEMS && <p className="font-ui text-xs text-text-secondary">and {entries.length - MAX_ITEMS} more</p>}
    </>
  );
}

const HEADING = "mb-1 mt-3 border-t border-bg-border pt-2 font-ui text-sm font-semibold text-text-primary";

interface ParamsPanelProps {
  rows: ParamRow[];
  config: StInstanceDetail["config"] | null;
  /** Version of the parameter set. */
  hash: string | null;
  loading: boolean;
  error: string | null;
  className?: string;
}

export function ParamsPanel({ rows, config, hash, loading, error, className }: ParamsPanelProps) {
  const rest = Object.fromEntries(Object.entries(config ?? {}).filter(([k]) => !["id", "strategy", "params", "limits", "instruments"].includes(k)));
  return (
    <Panel title="Parameters" className={className} bodyClass="max-h-[560px]" footer="Read-only. A change is made in the config file and needs a restart of the strategy host.">
      {!config ? (
        <Note tone={error ? "warn" : "neutral"}>{error ?? (loading ? "Loading" : "The host sent no config.")}</Note>
      ) : (
        <>
          {hash && <p className="mb-1 font-data text-xs text-text-secondary [overflow-wrap:anywhere]">Set {hash}</p>}
          {rows.length === 0 ? (
            <p className="font-ui text-sm text-text-secondary">The strategy has no parameters.</p>
          ) : (
            <dl>
              {rows.map((r) => (
                <div key={r.name} className="flex items-start justify-between gap-4 border-t border-bg-border/60 py-1 first:border-t-0">
                  <dt className="min-w-0">
                    <span className="font-data text-sm text-text-primary [overflow-wrap:anywhere]">{r.name}</span>
                    {r.description && <span className="block font-ui text-xs text-text-secondary">{r.description}</span>}
                  </dt>
                  <dd className="flex max-w-[50%] shrink-0 items-center gap-1.5 text-right font-data text-sm">
                    {r.isDefault && <Badge>default</Badge>}
                    <span className="[overflow-wrap:anywhere]">{plain(r.value)}</span>
                  </dd>
                </div>
              ))}
            </dl>
          )}
          <h3 className={HEADING}>Limits</h3>
          <Fields value={config.limits} />
          <h3 className={HEADING}>Rest of the config</h3>
          <Fields value={rest} />
        </>
      )}
    </Panel>
  );
}

interface StatePanelProps {
  snapshot: unknown;
  at: string | null;
  hostNow: string | null;
  loading: boolean;
  error: string | null;
  className?: string;
}

export function StatePanel({ snapshot, at, hostNow, loading, error, className }: StatePanelProps) {
  return (
    <Panel
      title="Stored state"
      className={className}
      bodyClass="max-h-[560px]"
      footer={at !== null && `What the strategy remembers over a restart, as it stored it ${uptime(ageS(at, hostNow))} ago.`}
    >
      {snapshot == null ? <Note tone={error ? "warn" : "neutral"}>{error ?? (loading ? "Loading" : "Nothing is stored yet.")}</Note> : <Fields value={snapshot} />}
    </Panel>
  );
}
