/**
 * When to ask again for a trade history that came back partial (S-04c).
 *
 * The terminal pays every page of a symbol's history from one REST budget, a
 * rolling minute, so a busy symbol first gets a part of it, marked by a source
 * that ends in ` (partial)`. Each later ask continues the walk. Some histories
 * stay partial for good (the server's page and time limits): asks that bring
 * nothing new get rarer and stop.
 *
 * Pure, no imports: tested by `node dashboard/lib/history.test.mjs`.
 */

const PARTIAL = " (partial)";
/** The server's budget window: one minute after an answer the whole budget is back. */
const ASK_EVERY_MS = 60_000;
/** Asks in a row without news before it stops (1 + 2 + 4 minutes). */
const IDLE_MAX = 3;

/** `stopped`: trades are missing, but asking brought nothing new. */
export type HistoryState = "complete" | "loading" | "stopped";

export const isPartial = (source: string): boolean => source.endsWith(PARTIAL);

/** The source without its partial mark. */
export const sourceName = (source: string): string => (isPartial(source) ? source.slice(0, -PARTIAL.length) : source);

/** Follows the answers for one window of one symbol. */
export class HistoryPacer {
  state: HistoryState = "complete";
  private reach: number | null = null;
  /** Due asks in a row without news. */
  private idle = 0;
  private next = Infinity;

  /**
   * Notes an answer. `source` null: the request failed. `reach` grows when older
   * trades arrived, e.g. the negated time of the oldest bar.
   */
  answer(source: string | null, reach: number, now: number): void {
    if (source !== null && !isPartial(source)) {
      this.state = "complete";
      this.next = Infinity;
      return;
    }
    const news = source !== null && (this.reach === null || reach > this.reach);
    if (news) {
      this.reach = reach;
      this.idle = 0;
      this.state = "loading";
    } else {
      // only an ask that was due tells that there is nothing more to get
      if (this.state !== "loading" || now < this.next) return;
      this.idle += 1;
      if (this.idle >= IDLE_MAX) {
        this.state = "stopped";
        this.next = Infinity;
        return;
      }
    }
    this.next = now + ASK_EVERY_MS * 2 ** this.idle;
  }

  /** Time to ask for the rest; never while the tab is hidden. */
  due(now: number, hidden: boolean): boolean {
    return this.state === "loading" && !hidden && now >= this.next;
  }
}
