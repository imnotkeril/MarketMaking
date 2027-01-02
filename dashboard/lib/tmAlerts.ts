/**
 * TERM-04 alerts of the terminal: what the list shows, which ones are news, and
 * what the form sends. The server keeps and fires them; nothing here sends an
 * order. Pure, tested by `tmAlerts.test.mjs`.
 */

export type AlertKind = "price" | "level" | "density";

interface AlertLike {
  id: string;
  symbol: string;
  kind: AlertKind;
  price: number | null;
  ticks: number | null;
  pct: number | null;
  huge_only: boolean;
  secs: number | null;
  armed: boolean;
  fired_at: number | null;
}

/** One key per firing: an alert that was armed again and fired again is news again. */
const keyOf = (a: AlertLike) => `${a.id}@${a.fired_at}`;

/** Keys of everything that has fired, to remember as told. */
export function firedKeys(list: readonly AlertLike[]): string[] {
  return list.filter((a) => a.fired_at !== null).map(keyOf);
}

/** Alerts that fired and were not told yet: live, after a lost connection, or while the page was closed. */
export function freshlyFired<T extends AlertLike>(list: readonly T[], told: readonly string[]): T[] {
  const known = new Set(told);
  return list.filter((a) => a.fired_at !== null && !known.has(keyOf(a)));
}

/** What an alert waits for. */
export function alertText(a: AlertLike): string {
  if (a.kind === "price") return `price ${a.price}`;
  if (a.kind === "level") return `within ${a.ticks !== null ? `${a.ticks} ticks` : `${a.pct}%`} of ${a.price}`;
  return `${a.huge_only ? "huge" : "big"} density within ${a.pct}%${a.secs ? `, ${a.secs} s` : ""}`;
}

/** Price of its line on a chart of `symbol`; null: no line. */
export function linePrice(a: AlertLike, symbol: string): number | null {
  return a.armed && a.symbol === symbol && a.kind !== "density" ? a.price : null;
}

/** A label at its line: `y` of the line (null: no line), width `w`, px. */
export interface Mark {
  y: number | null;
  w: number;
}

/**
 * Distance of each label from the right edge of a pane, px; null: its line is
 * out of view. Labels of lines closer than `h` stand side by side, so each one
 * can be clicked.
 */
export function placeMarks(marks: readonly Mark[], h: number, paneHeight: number): (number | null)[] {
  const placed: { y: number; from: number; to: number }[] = [];
  return marks.map(({ y, w }) => {
    if (y === null || y < 0 || y > paneHeight) return null;
    let from = 0;
    for (const p of placed.filter((q) => Math.abs(q.y - y) < h).sort((a, b) => a.from - b.from)) {
      if (from < p.to && from + w > p.from) from = p.to + 2;
    }
    placed.push({ y, from, to: from + w });
    return from;
  });
}

export interface AlertForm {
  kind: AlertKind;
  price: string;
  near: string;
  unit: "ticks" | "%";
  pct: string;
  secs: string;
  hugeOnly: boolean;
  note: string;
}

/** Step and thresholds of the ladder: a density alert keeps them as they are now. */
export interface LadderView {
  step: number;
  density: { mode: string; big: number; huge: number };
}

const above0 = (s: string) => s.trim() !== "" && Number(s) > 0;

/** Request fields of the form, or what is missing. */
export function alertBody(f: AlertForm, ladder: LadderView): Record<string, unknown> | string {
  const note = f.note.trim();
  if (f.kind !== "density" && !above0(f.price)) return "Enter a price";
  if (f.kind === "price") return { kind: f.kind, price: f.price.trim(), note };
  if (f.kind === "level") {
    if (!above0(f.near)) return "Enter the distance";
    if (f.unit === "ticks" && !Number.isInteger(Number(f.near))) return "Ticks are whole numbers";
    return { kind: f.kind, price: f.price.trim(), ...(f.unit === "ticks" ? { ticks: Number(f.near) } : { pct: f.near.trim() }), note };
  }
  if (!above0(f.pct)) return "Enter the distance";
  const secs = Number(f.secs);
  if (f.secs.trim() === "" || !Number.isInteger(secs) || secs < 0) return "Enter the seconds (0 or more)";
  return { kind: f.kind, pct: f.pct.trim(), secs, huge_only: f.hugeOnly, step: ladder.step, density: ladder.density, note };
}
