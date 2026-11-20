/**
 * Audit Log (§9 Page 7). A unified, filterable event table merging the session's
 * alerts (risk / system) and fills, with CSV / JSON export. Order-lifecycle and
 * regime rows will populate once those event streams carry timestamps; for now
 * the feed is driven by alertStore + fillStore.
 */
"use client";

import { useMemo, useState } from "react";
import { useAlertStore } from "@/stores/alertStore";
import { useFillStore } from "@/stores/fillStore";
import { cn } from "@/lib/utils";

type AuditType = "ALL" | "FILLS" | "RISK" | "SYSTEM";
const TYPES: AuditType[] = ["ALL", "FILLS", "RISK", "SYSTEM"];

interface Event {
  time: string;
  type: Exclude<AuditType, "ALL">;
  venue: string;
  event: string;
  details: string;
  severity: string;
}

const SEV_COLOR: Record<string, string> = {
  INFO: "text-text-secondary",
  WARNING: "text-warn",
  ERROR: "text-sell",
  CRITICAL: "text-sell font-semibold",
};

function download(name: string, content: string, mime: string) {
  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  URL.revokeObjectURL(url);
}

export function AuditLog() {
  const alerts = useAlertStore((s) => s.alerts);
  const fills = useFillStore((s) => s.fills);
  const [filter, setFilter] = useState<AuditType>("ALL");

  const events = useMemo<Event[]>(() => {
    const evs: Event[] = [];
    for (const a of alerts) {
      evs.push({
        time: a.timestamp,
        type: a.kind === "RiskWarning" ? "RISK" : "SYSTEM",
        venue: a.venue ?? "—",
        event: a.kind,
        details: a.message,
        severity: a.severity,
      });
    }
    for (const f of fills) {
      evs.push({
        time: f.timestamp,
        type: "FILLS",
        venue: f.venue,
        event: `FILL ${f.side}`,
        details: `${f.size} @ ${f.price} · fee ${f.fee}${f.pnl !== null ? ` · pnl ${f.pnl}` : ""}`,
        severity: "INFO",
      });
    }
    return evs.sort((a, b) => (a.time < b.time ? 1 : -1));
  }, [alerts, fills]);

  const filtered = filter === "ALL" ? events : events.filter((e) => e.type === filter);

  const exportCsv = () => {
    const header = "TIME,TYPE,VENUE,EVENT,DETAILS,SEVERITY";
    const rows = filtered.map((e) => [e.time, e.type, e.venue, e.event, `"${e.details.replace(/"/g, '""')}"`, e.severity].join(","));
    download("audit-log.csv", [header, ...rows].join("\n"), "text/csv");
  };
  const exportJson = () => download("audit-log.json", JSON.stringify(filtered, null, 2), "application/json");

  return (
    <div className="panel h-full">
      <div className="panel-header">
        <div className="flex items-center gap-2">
          <h3 className="panel-title">Audit Log</h3>
          <div className="flex gap-0.5">
            {TYPES.map((t) => (
              <button key={t} onClick={() => setFilter(t)} className={cn("font-data text-[10px] px-1.5 py-0.5 rounded-sm border", filter === t ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary")}>{t}</button>
            ))}
          </div>
        </div>
        <div className="flex items-center gap-1">
          <span className="font-ui text-xs text-text-muted mr-1">{filtered.length} events</span>
          <button onClick={exportCsv} className="font-data text-[10px] px-1.5 py-0.5 rounded-sm border border-bg-border text-text-secondary hover:text-text-primary">CSV</button>
          <button onClick={exportJson} className="font-data text-[10px] px-1.5 py-0.5 rounded-sm border border-bg-border text-text-secondary hover:text-text-primary">JSON</button>
        </div>
      </div>
      <div className="panel-body p-0 overflow-auto">
        <table className="w-full font-data text-xs">
          <thead className="sticky top-0 bg-bg-secondary">
            <tr className="text-text-muted">
              <th className="text-left px-2 py-1 font-normal">TIME</th>
              <th className="text-left px-2 py-1 font-normal">TYPE</th>
              <th className="text-left px-2 py-1 font-normal">VENUE</th>
              <th className="text-left px-2 py-1 font-normal">EVENT</th>
              <th className="text-left px-2 py-1 font-normal">DETAILS</th>
            </tr>
          </thead>
          <tbody>
            {filtered.length === 0 && <tr><td colSpan={5} className="text-center text-text-muted py-4">No events</td></tr>}
            {filtered.map((e, i) => (
              <tr key={i} className="border-t border-bg-border hover:bg-bg-tertiary/40">
                <td className="px-2 py-1 text-text-muted whitespace-nowrap">{new Date(e.time).toLocaleTimeString()}</td>
                <td className="px-2 py-1 text-text-secondary">{e.type}</td>
                <td className="px-2 py-1 text-text-secondary">{e.venue}</td>
                <td className={cn("px-2 py-1", SEV_COLOR[e.severity] ?? "text-text-secondary")}>{e.event}</td>
                <td className="px-2 py-1 text-text-secondary">{e.details}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
