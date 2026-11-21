/**
 * PAGE 6: System Health (§9 Page 6).
 * Panel 6.1 Component Status Grid | 6.2 Venue Latency History (24h) |
 * 6.3 Data Quality | 6.4 Resource Usage (1h) | 6.5 Error Rate (24h).
 * Data arrives on healthStore.current at 5s cadence (mock + real WS).
 */
"use client";

import {
  Bar,
  BarChart,
  CartesianGrid,
  Legend,
  Line,
  LineChart,
  ReferenceLine,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import { RC_INIT } from "@/components/charts/chartTheme";
import { useHealthStore } from "@/stores/healthStore";
import { ProgressBar } from "@/components/ui/ProgressBar";
import { StatusDot, type StatusKind } from "@/components/ui/StatusDot";
import { cn, fmtNum, fmtUptime } from "@/lib/utils";
import type { ComponentStatus } from "@/types";

const STATUS_DOT: Record<ComponentStatus, StatusKind> = {
  OK: "ok",
  DEGRADED: "warn",
  DOWN: "down",
};

const STATUS_ICON: Record<ComponentStatus, string> = {
  OK: "\u{1F7E2}", // green circle
  DEGRADED: "\u{1F7E1}", // yellow circle
  DOWN: "\u{1F534}", // red circle
};

const CHART_AXIS = { fill: "#888888", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const CHART_TOOLTIP_STYLE = { background: "#141b26", border: "1px solid #1e2633", fontSize: 11, fontFamily: "var(--font-jetbrains-mono)" };
const LATENCY_ALERT_MS = 200;

function hourLabel(iso: string): string {
  return new Date(iso).toLocaleTimeString("en-US", { hour12: false, hour: "2-digit", minute: "2-digit" });
}

export default function HealthPage() {
  const data = useHealthStore((s) => s.current);

  if (!data) {
    return (
      <div className="p-4">
        <div className="panel">
          <div className="panel-header">
            <h3 className="panel-title">System Health</h3>
          </div>
          <div className="panel-body flex items-center justify-center text-text-muted font-ui text-sm">
            Waiting for health snapshot...
          </div>
        </div>
      </div>
    );
  }

  const latencyData = data.latency_history.map((p) => ({
    time: hourLabel(p.timestamp),
    Binance: p.binance_ms,
    Coinbase: p.coinbase_ms,
    Kraken: p.kraken_ms,
  }));

  const resourceData = data.resource_history.map((p) => ({
    time: hourLabel(p.timestamp),
    "CPU %": p.resources.cpu_pct,
    "Memory MB": p.resources.mem_mb,
    "Net kbps": p.resources.net_kbps,
    "DB Queue": p.resources.db_queue_depth,
    "Redis Lag ms": p.resources.redis_lag_ms,
  }));

  const errorData = data.error_rates.map((b) => ({
    hour: `${b.hour.toString().padStart(2, "0")}:00`,
    "Venue Error": b.venue_error,
    "Stale Data": b.stale_data,
    Reconciliation: b.reconciliation,
    "Risk Warning": b.risk_warning,
  }));

  const r = data.resources;

  return (
    <div className="p-2 grid grid-cols-1 lg:grid-cols-2 gap-2">
      {/* Panel 6.1 — Component Status Grid */}
      <div className="panel lg:col-span-2">
        <div className="panel-header">
          <h3 className="panel-title">Component Status</h3>
          <span className="font-data text-xs text-text-muted">Uptime: {fmtUptime(data.uptime_s)}</span>
        </div>
        <div className="panel-body p-0 overflow-auto">
          <table className="w-full font-data text-xs border-collapse">
            <thead className="sticky top-0 bg-bg-tertiary z-10">
              <tr className="text-text-muted uppercase tracking-wide">
                <th className="text-left font-normal px-1.5 py-1">Component</th>
                <th className="text-center font-normal px-1.5 py-1">Status</th>
                <th className="text-left font-normal px-1.5 py-1">Detail</th>
              </tr>
            </thead>
            <tbody>
              {data.components.map((c) => (
                <tr key={c.name} className="border-b border-bg-border/40">
                  <td className="px-1.5 py-1 text-text-primary">{c.name}</td>
                  <td className="px-1.5 py-1 text-center">
                    <span title={c.status}>{STATUS_ICON[c.status]}</span>
                  </td>
                  <td className="px-1.5 py-1 text-text-secondary">{c.detail}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      {/* Panel 6.2 — Venue Latency History (24h) */}
      <div className="panel lg:col-span-2" style={{ height: 280 }}>
        <div className="panel-header">
          <h3 className="panel-title">Venue Latency History (24h)</h3>
          <span className="font-data text-xs text-warn">Alert zone &gt; {LATENCY_ALERT_MS}ms</span>
        </div>
        <div className="panel-body p-2">
          <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
            <LineChart data={latencyData} margin={{ top: 4, right: 8, left: 0, bottom: 0 }}>
              <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
              <XAxis dataKey="time" tick={CHART_AXIS} axisLine={{ stroke: "#1e2633" }} tickLine={false} minTickGap={32} />
              <YAxis tick={CHART_AXIS} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={36} unit="ms" />
              <Tooltip contentStyle={CHART_TOOLTIP_STYLE} labelStyle={{ color: "#aaaaaa" }} />
              <Legend wrapperStyle={{ fontSize: 11, fontFamily: "var(--font-ui)" }} />
              <ReferenceLine y={LATENCY_ALERT_MS} stroke="#fbbf24" strokeDasharray="4 2" strokeOpacity={0.6} />
              <Line type="monotone" dataKey="Binance" stroke="#5aa9ff" strokeWidth={1.5} dot={false} isAnimationActive={false} />
              <Line type="monotone" dataKey="Coinbase" stroke="#3ddc84" strokeWidth={1.5} dot={false} isAnimationActive={false} />
              <Line type="monotone" dataKey="Kraken" stroke="#a78bfa" strokeWidth={1.5} dot={false} isAnimationActive={false} />
            </LineChart>
          </ResponsiveContainer>
        </div>
      </div>

      {/* Panel 6.3 — Data Quality */}
      <div className="panel">
        <div className="panel-header">
          <h3 className="panel-title">Data Quality</h3>
        </div>
        <div className="panel-body p-0 overflow-auto">
          <table className="w-full font-data text-xs border-collapse">
            <thead className="sticky top-0 bg-bg-tertiary z-10">
              <tr className="text-text-muted uppercase tracking-wide">
                <th className="text-left font-normal px-1.5 py-1">Venue</th>
                <th className="text-center font-normal px-1.5 py-1">Status</th>
                <th className="text-right font-normal px-1.5 py-1">Latency</th>
                <th className="text-right font-normal px-1.5 py-1">Update Rate</th>
                <th className="text-right font-normal px-1.5 py-1">Gaps (1h)</th>
              </tr>
            </thead>
            <tbody>
              {data.venues.map((v) => (
                <tr key={v.venue} className="border-b border-bg-border/40">
                  <td className="px-1.5 py-1 text-text-primary">{v.venue}</td>
                  <td className="px-1.5 py-1 text-center">
                    <StatusDot status={STATUS_DOT[v.status]} pulse />
                  </td>
                  <td className={cn("px-1.5 py-1 text-right", v.latency_ms > LATENCY_ALERT_MS ? "text-sell" : "text-text-secondary")}>
                    {fmtNum(v.latency_ms, 1)}ms
                  </td>
                  <td className="px-1.5 py-1 text-right text-text-secondary">{fmtNum(v.update_rate_hz, 1)}Hz</td>
                  <td className={cn("px-1.5 py-1 text-right", v.gap_events_1h > 0 ? "text-warn" : "text-text-secondary")}>
                    {v.gap_events_1h}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      {/* Panel 6.4 — Resource Usage (1h) */}
      <div className="panel">
        <div className="panel-header">
          <h3 className="panel-title">Resource Usage</h3>
        </div>
        <div className="panel-body flex flex-col gap-2 p-2">
          <div className="flex items-center gap-2">
            <span className="font-ui text-xs text-text-muted w-20 shrink-0">CPU</span>
            <ProgressBar pct={r.cpu_pct} className="flex-1" />
            <span className="font-data text-xs text-text-primary w-12 text-right">{fmtNum(r.cpu_pct, 1)}%</span>
          </div>
          <div className="flex items-center gap-2">
            <span className="font-ui text-xs text-text-muted w-20 shrink-0">Memory</span>
            <ProgressBar pct={(r.mem_mb / r.mem_max_mb) * 100} className="flex-1" />
            <span className="font-data text-xs text-text-primary w-12 text-right">{Math.round(r.mem_mb)}MB</span>
          </div>
          <div className="grid grid-cols-3 gap-2 font-data text-xs mt-1">
            <div>
              <span className="font-ui text-text-muted block">Network I/O</span>
              <span className="text-text-primary">{fmtNum(r.net_kbps, 0)} kbps</span>
            </div>
            <div>
              <span className="font-ui text-text-muted block">DB Queue</span>
              <span className="text-text-primary">{r.db_queue_depth}</span>
            </div>
            <div>
              <span className="font-ui text-text-muted block">Redis Lag</span>
              <span className="text-text-primary">{fmtNum(r.redis_lag_ms, 1)}ms</span>
            </div>
          </div>
          <div className="flex-1 min-h-0 mt-1">
            <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
              <LineChart data={resourceData} margin={{ top: 4, right: 8, left: 0, bottom: 0 }}>
                <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
                <XAxis dataKey="time" tick={CHART_AXIS} axisLine={{ stroke: "#1e2633" }} tickLine={false} minTickGap={48} />
                <YAxis tick={CHART_AXIS} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={32} />
                <Tooltip contentStyle={CHART_TOOLTIP_STYLE} labelStyle={{ color: "#aaaaaa" }} />
                <Line type="monotone" dataKey="CPU %" stroke="#3ddc84" strokeWidth={1.5} dot={false} isAnimationActive={false} />
                <Line type="monotone" dataKey="Redis Lag ms" stroke="#a78bfa" strokeWidth={1.5} dot={false} isAnimationActive={false} />
              </LineChart>
            </ResponsiveContainer>
          </div>
        </div>
      </div>

      {/* Panel 6.5 — Error Rate (24h) */}
      <div className="panel lg:col-span-2" style={{ height: 260 }}>
        <div className="panel-header">
          <h3 className="panel-title">Error Rate (24h)</h3>
        </div>
        <div className="panel-body p-2">
          <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
            <BarChart data={errorData} margin={{ top: 4, right: 8, left: 0, bottom: 0 }}>
              <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
              <XAxis dataKey="hour" tick={CHART_AXIS} axisLine={{ stroke: "#1e2633" }} tickLine={false} minTickGap={24} />
              <YAxis tick={CHART_AXIS} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={28} allowDecimals={false} />
              <Tooltip contentStyle={CHART_TOOLTIP_STYLE} labelStyle={{ color: "#aaaaaa" }} />
              <Legend wrapperStyle={{ fontSize: 11, fontFamily: "var(--font-ui)" }} />
              <Bar dataKey="Venue Error" stackId="errors" fill="#ff5c5c" />
              <Bar dataKey="Stale Data" stackId="errors" fill="#fbbf24" />
              <Bar dataKey="Reconciliation" stackId="errors" fill="#5aa9ff" />
              <Bar dataKey="Risk Warning" stackId="errors" fill="#a78bfa" />
            </BarChart>
          </ResponsiveContainer>
        </div>
      </div>
    </div>
  );
}
