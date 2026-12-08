/**
 * Terminal trade journal (F2-15): round trips rebuilt from the paper fills
 * (entry / exit, size, gross / fees / net, R, duration, MAE / MFE from the
 * recorded trades), a note per trip (setup tag, emotion, planned risk for R,
 * IF/THEN rule, what to do better, chart snapshot link), the review grouped by
 * setup / UTC hour / weekday, and CSV export. Notes are the only writes here
 * (JWT, no trade token): nothing on this page places or changes orders.
 */
"use client";

import Link from "next/link";
import { useCallback, useEffect, useMemo, useState } from "react";
import { byHour, bySetup, byWeekday, duration, toCsv, totals, type Group } from "@/lib/journal";
import { loadJournal, saveJournalNote } from "@/lib/tmApi";
import { cn, pnlColor } from "@/lib/utils";
import type { TmJournalNote, TmJournalRow, TmSetupTag } from "@/types";

const TAGS: { v: TmSetupTag; label: string }[] = [
  { v: "", label: "—" },
  { v: "density_bounce", label: "density bounce" },
  { v: "breakout", label: "breakout" },
  { v: "false_breakout", label: "false breakout" },
  { v: "cvd_divergence", label: "CVD divergence" },
  { v: "other", label: "other" },
];
const EMOTIONS = ["", "calm", "confident", "fomo", "fear", "revenge", "bored", "tilt"];
const DAYS = [1, 7, 30, 90];

const n2 = (v: number | null | undefined, d = 2) => (v === null || v === undefined ? "–" : v.toFixed(d));
const signed = (v: number) => `${v >= 0 ? "+" : "−"}${Math.abs(v).toFixed(2)}`;
const empty = (trip_id: string): Omit<TmJournalNote, "updated_at"> => ({ trip_id, tag: "", notes: "", if_then: "", better: "", emotion: "", risk: null, snapshot_url: "" });

function GroupTable({ title, rows }: { title: string; rows: Group[] }) {
  return (
    <div className="min-w-0">
      <div className="mb-1 font-ui text-[11px] uppercase tracking-wide text-text-muted">{title}</div>
      <table className="w-full font-data text-xs">
        <thead className="text-text-muted">
          <tr>
            <th className="text-left font-normal" />
            <th className="text-right font-normal">n</th>
            <th className="text-right font-normal">win</th>
            <th className="text-right font-normal">net</th>
            <th className="text-right font-normal">avg</th>
            <th className="text-right font-normal">R</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((g) => (
            <tr key={g.key}>
              <td>{g.key}</td>
              <td className="text-right">{g.trades}</td>
              <td className="text-right">{(g.winRate * 100).toFixed(0)}%</td>
              <td className={cn("text-right", pnlColor(g.net))}>{signed(g.net)}</td>
              <td className={cn("text-right", pnlColor(g.avgNet))}>{signed(g.avgNet)}</td>
              <td className="text-right">{n2(g.avgR)}</td>
            </tr>
          ))}
          {rows.length === 0 && (
            <tr>
              <td colSpan={6} className="text-text-muted">
                no closed trips
              </td>
            </tr>
          )}
        </tbody>
      </table>
    </div>
  );
}

function NoteEditor({ row, onSaved }: { row: TmJournalRow; onSaved: () => void }) {
  const [n, setN] = useState(() => (row.note ? { ...row.note } : empty(row.trip.id)));
  const [msg, setMsg] = useState<string | null>(null);
  useEffect(() => {
    setN(row.note ? { ...row.note } : empty(row.trip.id));
    setMsg(null);
  }, [row]);
  const field = "w-full rounded border border-bg-border bg-bg-primary px-1 py-0.5 font-data text-xs text-text-primary";
  const save = async () => {
    const err = await saveJournalNote({ ...n, risk: n.risk !== null && n.risk > 0 ? n.risk : null });
    setMsg(err ?? "saved");
    if (!err) onSaved();
  };
  return (
    <div className="flex flex-col gap-1.5 text-xs font-ui" data-testid="note-editor">
      <div className="font-data text-text-muted">{row.trip.id}</div>
      <label className="flex items-center gap-2">
        <span className="w-20 text-text-muted">setup</span>
        <select aria-label="Setup tag" className={field} value={n.tag} onChange={(e) => setN({ ...n, tag: e.target.value as TmSetupTag })}>
          {TAGS.map((t) => (
            <option key={t.v} value={t.v}>
              {t.label}
            </option>
          ))}
        </select>
      </label>
      <label className="flex items-center gap-2">
        <span className="w-20 text-text-muted">emotion</span>
        <select aria-label="Emotion" className={field} value={n.emotion} onChange={(e) => setN({ ...n, emotion: e.target.value })}>
          {(EMOTIONS.includes(n.emotion) ? EMOTIONS : [...EMOTIONS, n.emotion]).map((e) => (
            <option key={e} value={e}>
              {e || "—"}
            </option>
          ))}
        </select>
      </label>
      <label className="flex items-center gap-2">
        <span className="w-20 text-text-muted">risk USDT</span>
        <input
          aria-label="Planned risk"
          type="number"
          min={0}
          step="any"
          className={field}
          value={n.risk ?? ""}
          onChange={(e) => setN({ ...n, risk: e.target.value === "" ? null : Number(e.target.value) })}
        />
      </label>
      <label className="flex flex-col gap-0.5">
        <span className="text-text-muted">IF … THEN …</span>
        <textarea aria-label="IF THEN" rows={2} maxLength={1000} className={field} value={n.if_then} onChange={(e) => setN({ ...n, if_then: e.target.value })} />
      </label>
      <label className="flex flex-col gap-0.5">
        <span className="text-text-muted">what could I do better</span>
        <textarea aria-label="Better" rows={2} maxLength={1000} className={field} value={n.better} onChange={(e) => setN({ ...n, better: e.target.value })} />
      </label>
      <label className="flex flex-col gap-0.5">
        <span className="text-text-muted">notes</span>
        <textarea aria-label="Notes" rows={3} maxLength={4000} className={field} value={n.notes} onChange={(e) => setN({ ...n, notes: e.target.value })} />
      </label>
      <label className="flex items-center gap-2">
        <span className="w-20 text-text-muted">snapshot</span>
        <input aria-label="Snapshot URL" placeholder="https://…" maxLength={500} className={field} value={n.snapshot_url} onChange={(e) => setN({ ...n, snapshot_url: e.target.value })} />
      </label>
      {n.snapshot_url.startsWith("https://") && (
        <a href={n.snapshot_url} target="_blank" rel="noopener noreferrer" className="text-info underline">
          open snapshot
        </a>
      )}
      <div className="flex items-center gap-2">
        <button type="button" onClick={() => void save()} className="rounded border border-info px-2 py-0.5 text-info">
          Save note
        </button>
        {msg && <span className={msg === "saved" ? "text-buy" : "text-sell"}>{msg}</span>}
      </div>
    </div>
  );
}

export default function JournalPage() {
  const [days, setDays] = useState(7);
  const [rows, setRows] = useState<TmJournalRow[] | null>(null);
  const [err, setErr] = useState(false);
  const [sel, setSel] = useState<string | null>(null);

  const load = useCallback(async () => {
    const r = await loadJournal(days);
    setErr(r === null);
    if (r) setRows(r);
  }, [days]);
  useEffect(() => {
    void load();
  }, [load]);

  const list = useMemo(() => rows ?? [], [rows]);
  const tot = useMemo(() => totals(list), [list]);
  const current = list.find((r) => r.trip.id === sel) ?? null;

  const exportCsv = () => {
    const blob = new Blob([toCsv(list)], { type: "text/csv;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `terminal-journal-${new Date().toISOString().slice(0, 10)}-${days}d.csv`;
    a.click();
    URL.revokeObjectURL(a.href);
  };

  return (
    <div className="flex h-full flex-col bg-bg-primary">
      <div className="flex flex-wrap items-center gap-3 border-b border-bg-border px-3 py-1.5 text-xs font-ui">
        <Link href="/terminal" className="text-text-muted hover:text-text-primary">
          ← Terminal
        </Link>
        <span className="uppercase tracking-wide text-text-primary">Journal · paper</span>
        <span className="flex gap-1">
          {DAYS.map((d) => (
            <button
              key={d}
              type="button"
              onClick={() => setDays(d)}
              className={d === days ? "rounded bg-bg-secondary px-1.5 text-text-primary" : "rounded px-1.5 text-text-muted hover:text-text-primary"}
            >
              {d}d
            </button>
          ))}
        </span>
        <span className="font-data">
          {tot.trades} closed · win {(tot.winRate * 100).toFixed(0)}% · net <span className={pnlColor(tot.net)}>{signed(tot.net)}</span> · fees {tot.fees.toFixed(2)} · avg R {n2(tot.avgR)}
        </span>
        <span className="flex-1" />
        {err && <span className="text-sell">terminal unreachable</span>}
        <button type="button" onClick={exportCsv} disabled={list.length === 0} className="rounded border border-bg-border px-2 py-0.5 text-text-muted hover:text-text-primary disabled:opacity-40">
          Export CSV
        </button>
      </div>
      <div className="grid min-h-0 flex-1 grid-cols-[1fr_340px] gap-px bg-bg-border">
        <div className="flex min-h-0 flex-col bg-bg-primary">
          <div className="min-h-0 flex-1 overflow-auto">
            <table className="w-full font-data text-xs" data-testid="journal-table">
              <thead className="sticky top-0 bg-bg-elevated text-text-muted">
                <tr>
                  {["open (local)", "symbol", "side", "qty", "entry", "exit", "gross", "fees", "net", "R", "time", "MAE", "MFE", "setup"].map((h) => (
                    <th key={h} className="px-1.5 py-0.5 text-right font-normal first:text-left">
                      {h}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {list.map((r) => {
                  const t = r.trip;
                  const open = t.close_ts === null;
                  return (
                    <tr
                      key={t.id}
                      onClick={() => setSel(t.id)}
                      className={cn("cursor-pointer border-b border-bg-border/40 hover:bg-bg-secondary", sel === t.id && "bg-bg-secondary")}
                    >
                      <td className="px-1.5 py-0.5">{new Date(t.open_ts).toLocaleString()}</td>
                      <td className="px-1.5 text-right">{t.symbol}</td>
                      <td className={cn("px-1.5 text-right", t.long ? "text-buy" : "text-sell")}>{t.long ? "long" : "short"}</td>
                      <td className="px-1.5 text-right">{t.max_qty}</td>
                      <td className="px-1.5 text-right">{t.entry_avg}</td>
                      <td className="px-1.5 text-right">{open ? "open" : t.exit_avg}</td>
                      <td className={cn("px-1.5 text-right", pnlColor(t.gross))}>{signed(t.gross)}</td>
                      <td className="px-1.5 text-right">{t.fees.toFixed(3)}</td>
                      <td className={cn("px-1.5 text-right", pnlColor(t.net))}>{signed(t.net)}</td>
                      <td className="px-1.5 text-right">{n2(r.r)}</td>
                      <td className="px-1.5 text-right">{open ? "–" : duration(t.close_ts! - t.open_ts)}</td>
                      <td className="px-1.5 text-right text-sell">{n2(r.mae)}</td>
                      <td className="px-1.5 text-right text-buy">{n2(r.mfe)}</td>
                      <td className="px-1.5 text-right">{r.note?.tag ? r.note.tag.replace(/_/g, " ") : "–"}</td>
                    </tr>
                  );
                })}
                {rows !== null && list.length === 0 && (
                  <tr>
                    <td colSpan={14} className="p-3 text-text-muted">
                      No trips in {days} d
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
          <div className="grid grid-cols-3 gap-4 border-t border-bg-border p-2" data-testid="review">
            <GroupTable title="By setup" rows={bySetup(list)} />
            <GroupTable title="By hour of entry (UTC)" rows={byHour(list)} />
            <GroupTable title="By weekday (UTC)" rows={byWeekday(list)} />
          </div>
        </div>
        <div className="min-h-0 overflow-auto bg-bg-primary p-2">
          {current ? <NoteEditor row={current} onSaved={() => void load()} /> : <div className="text-xs text-text-muted">Pick a trip to tag it and write the note.</div>}
        </div>
      </div>
    </div>
  );
}
