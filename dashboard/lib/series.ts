/**
 * Time-series merge helpers for bounded history buffers.
 */

/**
 * Merge `incoming` into `existing` (both ascending by `getT`, seconds).
 * Fast path: incoming points newer than the last stored point are appended,
 * a point with the same time overwrites the last one, older points are ignored.
 * Returns `existing` itself when nothing changed. Trims (amortized, in chunks)
 * to `max`.
 */
export function appendByTime<T>(existing: T[], incoming: T[], getT: (x: T) => number, max: number): T[] {
  if (incoming.length === 0) return existing;
  let out: T[] | null = null;
  let lastT = existing.length ? getT(existing[existing.length - 1]) : -Infinity;
  for (const p of incoming) {
    const t = getT(p);
    if (t > lastT) {
      if (!out) out = existing.slice();
      out.push(p);
      lastT = t;
    } else if (t === lastT && existing.length > 0) {
      if (!out) out = existing.slice();
      out[out.length - 1] = p;
    }
  }
  if (!out) return existing;
  return out.length > max * 1.1 ? out.slice(-max) : out;
}

/**
 * Full merge of two ascending series, deduping by `keyOf` (existing wins on
 * collision), result ascending by `getT` and capped to the newest `max`.
 */
export function mergeSeries<T>(
  existing: T[],
  incoming: T[],
  getT: (x: T) => number,
  keyOf: (x: T) => string | number,
  max: number,
): T[] {
  if (incoming.length === 0) return existing;
  const seen = new Set<string | number>();
  const all: T[] = [];
  for (const x of existing) {
    seen.add(keyOf(x));
    all.push(x);
  }
  for (const x of incoming) {
    const k = keyOf(x);
    if (!seen.has(k)) {
      seen.add(k);
      all.push(x);
    }
  }
  all.sort((a, b) => getT(a) - getT(b));
  return all.length > max ? all.slice(-max) : all;
}
