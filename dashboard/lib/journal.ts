/**
 * Trade journal helpers (F2-15): review stats grouped by setup tag, UTC hour
 * and weekday of the entry, and CSV export. Pure, no imports: tested by
 * `node dashboard/lib/journal.test.mjs`. Rows are the API's `TmJournalRow`
 * (structural types here so the file stays import-free).
 */

export interface JTrip {
  id: string;
  symbol: string;
  long: boolean;
  open_ts: number;
  close_ts: number | null;
  max_qty: number;
  entry_avg: number;
  exit_avg: number;
  gross: number;
  fees: number;
  net: number;
  fills: number;
}

export interface JNote {
  tag: string;
  notes: string;
  if_then: string;
  better: string;
  emotion: string;
  risk: number | null;
  snapshot_url: string;
}

export interface JRow {
  trip: JTrip;
  mae: number | null;
  mfe: number | null;
  r: number | null;
  note: JNote | null;
}

export interface Group {
  key: string;
  trades: number;
  wins: number;
  winRate: number;
  net: number;
  fees: number;
  avgNet: number;
  /** Mean R over trades that have one; null when none. */
  avgR: number | null;
}

export const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const closed = (rows: JRow[]) => rows.filter((r) => r.trip.close_ts !== null);

function group(rows: JRow[], keyOf: (r: JRow) => string, order?: string[]): Group[] {
  const m = new Map<string, JRow[]>();
  for (const r of closed(rows)) {
    const k = keyOf(r);
    m.set(k, [...(m.get(k) ?? []), r]);
  }
  const out: Group[] = [];
  m.forEach((rs, key) => {
    const wins = rs.filter((r) => r.trip.net > 0).length;
    const net = rs.reduce((a, r) => a + r.trip.net, 0);
    const rr = rs.filter((r) => r.r !== null).map((r) => r.r as number);
    out.push({
      key,
      trades: rs.length,
      wins,
      winRate: wins / rs.length,
      net,
      fees: rs.reduce((a, r) => a + r.trip.fees, 0),
      avgNet: net / rs.length,
      avgR: rr.length ? rr.reduce((a, b) => a + b, 0) / rr.length : null,
    });
  });
  if (order) return out.sort((a, b) => order.indexOf(a.key) - order.indexOf(b.key));
  return out.sort((a, b) => b.net - a.net);
}

/** Closed trips by setup tag ("untagged" when none). */
export const bySetup = (rows: JRow[]) => group(rows, (r) => r.note?.tag || "untagged");
/** Closed trips by UTC hour of the entry ("00".."23"). */
export const byHour = (rows: JRow[]) =>
  group(rows, (r) => String(new Date(r.trip.open_ts).getUTCHours()).padStart(2, "0"), Array.from({ length: 24 }, (_, i) => String(i).padStart(2, "0")));
/** Closed trips by UTC weekday of the entry. */
export const byWeekday = (rows: JRow[]) => group(rows, (r) => WEEKDAYS[new Date(r.trip.open_ts).getUTCDay()], WEEKDAYS);

/** Totals of closed trips. */
export function totals(rows: JRow[]): Group {
  return group(rows, () => "all")[0] ?? { key: "all", trades: 0, wins: 0, winRate: 0, net: 0, fees: 0, avgNet: 0, avgR: null };
}

const iso = (ms: number | null) => (ms === null ? "" : new Date(ms).toISOString());
function cell(v: string | number | null): string {
  if (v === null) return "";
  const s = String(v);
  // quote when needed; a leading = + - @ tab CR is neutralized against spreadsheet formula injection
  const safe = /^[=+\-@\t\r]/.test(s) && typeof v === "string" ? `'${s}` : s;
  return /[",\n\r]/.test(safe) ? `"${safe.replace(/"/g, '""')}"` : safe;
}

export const CSV_HEADER = [
  "trip_id", "symbol", "side", "open_utc", "close_utc", "duration_s", "max_qty", "entry", "exit", "gross", "fees", "net", "r", "mae", "mfe",
  "fills", "tag", "emotion", "risk", "if_then", "better", "notes", "snapshot_url",
];

/** CSV of the rows (one line per trip, RFC 4180 quoting). */
export function toCsv(rows: JRow[]): string {
  const lines = [CSV_HEADER.join(",")];
  for (const r of rows) {
    const t = r.trip;
    const n = r.note;
    lines.push(
      [
        t.id, t.symbol, t.long ? "long" : "short", iso(t.open_ts), iso(t.close_ts),
        t.close_ts === null ? null : Math.round((t.close_ts - t.open_ts) / 1000),
        t.max_qty, t.entry_avg, t.exit_avg, t.gross, t.fees, t.net, r.r, r.mae, r.mfe, t.fills,
        n?.tag ?? "", n?.emotion ?? "", n?.risk ?? null, n?.if_then ?? "", n?.better ?? "", n?.notes ?? "", n?.snapshot_url ?? "",
      ]
        .map(cell)
        .join(","),
    );
  }
  return lines.join("\n") + "\n";
}

/** "1h 02m", "45s". */
export function duration(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, "0")}m`;
}
