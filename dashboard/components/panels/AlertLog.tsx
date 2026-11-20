/**
 * Panel 1.15 — Alert Log (§9 Page 1).
 * Icons: WARNING / INFO / ERROR / CRITICAL. Columns: TIME | ICON | MESSAGE.
 * Max 50 entries (alertStore bound), scrollable. Filter: ALL / WARNING+ / ERROR+.
 */
"use client";

import { alertPassesFilter, useAlertStore, type AlertFilter } from "@/stores/alertStore";
import { cn, fmtTime } from "@/lib/utils";
import type { AlertSeverity } from "@/types";

const SEVERITY_ICON: Record<AlertSeverity, { icon: string; color: string }> = {
  INFO: { icon: "✅", color: "text-buy" }, // checkmark
  WARNING: { icon: "⚠️", color: "text-warn" },
  ERROR: { icon: "\u{1F534}", color: "text-sell" },
  CRITICAL: { icon: "\u{1F6A8}", color: "text-sell" },
};

const FILTER_LABEL: Record<AlertFilter, string> = {
  ALL: "All",
  WARNING_PLUS: "Warning+",
  ERROR_PLUS: "Error+",
};

export function AlertLog() {
  const alerts = useAlertStore((s) => s.alerts);
  const filter = useAlertStore((s) => s.filter);
  const setFilter = useAlertStore((s) => s.setFilter);

  const filtered = alerts.filter((a) => alertPassesFilter(a, filter));

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Alert Log</h3>
        <div className="flex items-center gap-1">
          {(Object.keys(FILTER_LABEL) as AlertFilter[]).map((f) => (
            <button
              key={f}
              onClick={() => setFilter(f)}
              className={cn(
                "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                filter === f ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary",
              )}
            >
              {FILTER_LABEL[f]}
            </button>
          ))}
        </div>
      </div>
      <div className="panel-body p-0 overflow-auto">
        <table className="w-full font-data text-xs border-collapse">
          <tbody>
            {filtered.map((a) => {
              const sev = SEVERITY_ICON[a.severity];
              return (
                <tr key={a.id} className="border-b border-bg-border/40 hover:bg-bg-tertiary/60 align-top">
                  <td className="px-1.5 py-1 text-text-secondary whitespace-nowrap">{fmtTime(a.timestamp)}</td>
                  <td className={cn("px-1.5 py-1", sev.color)}>{sev.icon}</td>
                  <td className="px-1.5 py-1 text-text-primary">
                    {a.message}
                    {a.venue && <span className="text-text-muted"> ({a.venue})</span>}
                  </td>
                </tr>
              );
            })}
            {filtered.length === 0 && (
              <tr>
                <td colSpan={3} className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">
                  No alerts
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <div className="panel-footer">
        {filtered.length} / {alerts.length} alerts &mdash; max 50 retained
      </div>
    </div>
  );
}
