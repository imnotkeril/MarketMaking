/**
 * Tape helpers (F2-10), pure functions: aggregation of prints from one taker
 * order (same ms, same side), the size filter and tape speed. Inputs are
 * newest first, as the terminal store keeps them. No imports, so
 * `node dashboard/lib/tape.test.mjs` runs the tests without a bundler.
 */

export interface Print {
  ts: number;
  price: number;
  qty: number;
  side: string;
  liq: boolean;
}

export interface TapeRow extends Print {
  /** Prints merged into this row. */
  n: number;
  /** Notional in quote currency. */
  usd: number;
}

/**
 * Merges runs of prints with the same ms and side (liquidations never merge).
 * Size and notional add up; the price is the newest print's (the deepest level
 * the order reached).
 */
export function aggregate(trades: Print[], on: boolean, contractSize = 1): TapeRow[] {
  const out: TapeRow[] = [];
  for (const t of trades) {
    const usd = t.price * t.qty * contractSize;
    const last = out[out.length - 1];
    if (on && last && !t.liq && !last.liq && last.ts === t.ts && last.side === t.side) {
      last.qty += t.qty;
      last.usd += usd;
      last.n += 1;
    } else {
      out.push({ ...t, n: 1, usd });
    }
  }
  return out;
}

/** Hides rows under the minimum (in coin or quote units); liquidations always pass when `keepLiq`. */
export function filterRows(rows: TapeRow[], min: number, unit: "coin" | "usdt", keepLiq = true): TapeRow[] {
  if (!(min > 0)) return rows;
  return rows.filter((r) => (keepLiq && r.liq) || (unit === "coin" ? r.qty : r.usd) >= min);
}

export interface Speed {
  /** Prints per second over the last 10 s. */
  pps: number;
  /** Quote volume per second over the last 10 s. */
  ups: number;
  /** Quote volume per 1-second bucket, oldest first (sparkline). */
  buckets: number[];
}

/** Tape speed at `now` (ms) from prints newest first. */
export function speed(trades: Print[], now: number, seconds = 60, contractSize = 1): Speed {
  const buckets = new Array<number>(seconds).fill(0);
  let n10 = 0;
  let u10 = 0;
  for (const t of trades) {
    const age = now - t.ts;
    if (age < 0) continue;
    if (age >= seconds * 1000) break;
    const usd = t.price * t.qty * contractSize;
    buckets[seconds - 1 - Math.floor(age / 1000)] += usd;
    if (age < 10_000) {
      n10 += 1;
      u10 += usd;
    }
  }
  return { pps: n10 / 10, ups: u10 / 10, buckets };
}
