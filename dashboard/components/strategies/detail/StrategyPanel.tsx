/**
 * What the strategy itself sees: grid levels, the z-score of a pair, CVD
 * extremes, quotes of the market maker. The view is picked by the shape of the
 * snapshot, so an unknown strategy simply has none (its fields are in the
 * "Stored state" panel). Stored by the host about every 10 seconds.
 */
"use client";

import { CartesianGrid, Line as Curve, LineChart, ReferenceArea, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis, type TooltipContentProps } from "recharts";
import { COLORS, RC_INIT } from "@/components/charts/chartTheme";
import { Badge } from "@/components/ui/Badge";
import { ageS, price, quantity, signedBps, uptime, utcShort } from "@/lib/stFormat";
import { cn } from "@/lib/utils";
import { cvdView, gridView, mmView, pairsView, type CvdView, type GridView, type MmView, type PairsView } from "./model";
import { Line, Note, Panel, TEXT } from "./parts";

/** The host stores a snapshot every 10 s. */
const OLD_S = 60;

const words = (code: string) => code.replace(/_/g, " ");
const decimals = (v: number | null, digits: number) => (v === null ? "–" : v.toFixed(digits));
const signed = (v: number) => `${v > 0 ? "+" : ""}${quantity(v)}`;

// ---------------------------------------------------------------- grid

function Grid({ g, hostNow }: { g: GridView; hostNow: string | null }) {
  const below = g.mid === null ? -1 : g.levels.findIndex((l) => l.price < (g.mid as number));
  const middle = below === -1 ? g.levels.length : below;
  const mid = g.mid !== null && (
    <tr key="mid" className="border-y border-info/60 bg-info/10">
      <td className="px-2 py-0.5 text-info">{price(g.mid)}</td>
      <td className="px-2 py-0.5 text-right font-ui text-xs text-text-secondary" colSpan={2}>
        mid, a minute old at most
      </td>
    </tr>
  );
  return (
    <>
      <dl className="mb-2">
        <Line label="Phase">
          <Badge variant={g.phase === "active" ? "buy" : "warn"}>{words(g.phase)}</Badge>
        </Line>
        {g.phase === "waiting" && <Line label="Next grid">{g.until === null ? "as soon as there is a book" : `${utcShort(g.until)} UTC`}</Line>}
        {g.flatten && <Line label="Closing">closes the position, then waits</Line>}
        <Line label="Inventory" title="Position of the strategy against its cap, in units of the venue">
          {g.position === null ? "–" : signed(g.position)}
          {g.cap !== null && <span className="text-text-secondary"> of {quantity(g.cap)}</span>}
        </Line>
        <Line label="Order size">{g.unit === null ? "–" : quantity(g.unit)}</Line>
        <Line label="Last fill or build">{g.lastFillAt === null ? "–" : `${uptime(ageS(g.lastFillAt, hostNow))} ago`}</Line>
        <Line label="Volatility" title="Deviation of one-minute returns, now and when this grid was built. A large change rebuilds the grid.">
          {g.vol === null ? "window not full" : `${decimals(g.vol, 1)} bps a minute`}
          {g.baseVol !== null && <span className="text-text-secondary">, was {decimals(g.baseVol, 1)}</span>}
        </Line>
      </dl>
      {g.levels.length === 0 ? (
        <Note>No grid stands now.</Note>
      ) : (
        <table className="w-full border-collapse font-data text-sm">
          <thead className="text-left font-ui text-xs text-text-secondary">
            <tr>
              <th scope="col" className="px-2 py-1 font-normal">
                Level
              </th>
              <th scope="col" className="px-2 py-1 text-right font-normal">
                From mid
              </th>
              <th scope="col" className="px-2 py-1 text-right font-normal">
                Resting
              </th>
            </tr>
          </thead>
          <tbody>
            {g.levels.slice(0, middle).map((l) => (
              <GridLevel key={l.price} level={l} mid={g.mid} />
            ))}
            {mid}
            {g.levels.slice(middle).map((l) => (
              <GridLevel key={l.price} level={l} mid={g.mid} />
            ))}
          </tbody>
        </table>
      )}
      {g.note && <p className="mt-2 font-ui text-xs text-text-secondary">Last message: {g.note}</p>}
    </>
  );
}

function GridLevel({ level, mid }: { level: GridView["levels"][number]; mid: number | null }) {
  return (
    <tr className="border-t border-bg-border">
      <td className="px-2 py-0.5">{price(level.price)}</td>
      <td className="px-2 py-0.5 text-right text-text-secondary">{mid === null ? "–" : signedBps((level.price / mid - 1) * 10_000, 0)}</td>
      <td className="px-2 py-0.5 text-right">
        {level.orders.length === 0 ? (
          <span className="text-text-secondary">none</span>
        ) : (
          level.orders.map((o, n) => (
            <div key={n} className={o.side === "BUY" ? "text-buy" : "text-sell"}>
              {o.side.toLowerCase()} {quantity(o.left)}
              {o.reduceOnly && <span className="text-xs text-text-secondary"> closes</span>}
            </div>
          ))
        )}
      </td>
    </tr>
  );
}

// ---------------------------------------------------------------- pairs

const TICK = { fill: "#9aa4b2", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const clock = (ms: number) => new Date(ms).toISOString().slice(11, 16);

function ZTooltip({ active, payload }: TooltipContentProps) {
  const p = payload?.[0]?.payload as PairsView["z"][number] | undefined;
  if (!active || !p) return null;
  return (
    <div className="rounded-sm border border-bg-border bg-bg-tertiary px-2 py-1 font-data text-xs text-text-primary">
      {clock(p.t)} UTC, z {p.z.toFixed(2)}
    </div>
  );
}

function ZTone(z: number, levels: PairsView["levels"]): string {
  const size = Math.abs(z);
  if (!levels) return "text-text-primary";
  return size >= levels.stop ? "text-sell" : size >= levels.entry ? "text-warn" : "text-text-primary";
}

function Pairs({ p }: { p: PairsView }) {
  const last = p.z[p.z.length - 1];
  const l = p.levels;
  const top = Math.ceil(Math.max(l ? l.entry + 0.5 : 2, ...p.z.map((x) => Math.abs(x.z))));
  return (
    <>
      <div className="mb-1 flex items-baseline justify-between gap-3">
        <span className="font-ui text-sm text-text-secondary">z-score of the spread</span>
        <span className={cn("font-data text-xl", last ? ZTone(last.z, l) : "text-text-secondary")}>{last ? last.z.toFixed(2) : "–"}</span>
      </div>
      {p.z.length > 0 ? (
        <div className="h-[190px]">
          <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
            <LineChart data={p.z} margin={{ top: 6, right: 8, left: 0, bottom: 0 }}>
              <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
              <XAxis dataKey="t" type="number" domain={["dataMin", "dataMax"]} tickFormatter={clock} tick={TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} minTickGap={40} />
              <YAxis domain={[-top, top]} tick={TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={30} allowDecimals={false} />
              {l && <ReferenceArea y1={-l.exit} y2={l.exit} fill={COLORS.buy} fillOpacity={0.12} />}
              {l && [l.entry, -l.entry].map((y) => <ReferenceLine key={y} y={y} stroke={COLORS.warn} strokeDasharray="4 3" />)}
              {l && l.stop <= top && [l.stop, -l.stop].map((y) => <ReferenceLine key={y} y={y} stroke={COLORS.sell} strokeDasharray="4 3" />)}
              <Tooltip content={ZTooltip} isAnimationActive={false} />
              <Curve type="linear" dataKey="z" stroke={COLORS.info} strokeWidth={1.5} dot={false} isAnimationActive={false} />
            </LineChart>
          </ResponsiveContainer>
        </div>
      ) : (
        <Note>{p.bars <= p.need ? `Collecting closes: ${p.bars} of ${p.need + 1} before the first z-score.` : "The closes give no usable relation of the two legs."}</Note>
      )}
      {l && p.z.length > 0 && (
        <p className="mb-2 flex flex-wrap gap-x-3 font-data text-xs">
          <span className="text-warn">entry {l.entry}</span>
          <span className="text-buy">exit inside {l.exit}</span>
          <span className="text-sell">stop {l.stop}</span>
        </p>
      )}
      <dl>
        <Line label="Phase">
          <Badge variant={p.phase === "idle" ? "neutral" : p.phase === "holding" ? "buy" : "warn"}>{words(p.phase)}</Badge>
        </Line>
        <Line label="Next entry" title="After a trade the strategy waits until the spread was back inside the exit level">
          {p.armed ? "allowed" : "waits for a return inside the exit level"}
        </Line>
        {p.model && (
          <>
            <Line label="Hedge ratio" title="Hedge value per unit of value of the first leg">
              {p.model.beta.toFixed(3)}
            </Line>
            <Line label="Half-life">{p.model.halfLife === null ? "does not revert" : `${p.model.halfLife.toFixed(1)} min`}</Line>
            <Line label="One z in bps" title="Deviation of the spread, as a part of the value of the first leg">
              {(p.model.sigma * 10_000).toFixed(1)}
            </Line>
          </>
        )}
        <Line label="Closes">
          {p.bars}
          <span className="text-text-secondary"> stored</span>
        </Line>
        {p.timeStop && <Line label="Time stop">{utcShort(p.timeStop)} UTC</Line>}
      </dl>
      {p.model && (
        <p className="mt-1 font-ui text-xs text-text-secondary">
          {p.frozen ? "Uses the relation the open trade was entered with." : "Computed here from the stored closes with the formulas of the strategy."}
        </p>
      )}
    </>
  );
}

// ---------------------------------------------------------------- CVD divergence

function Cvd({ c }: { c: CvdView }) {
  return (
    <>
      <dl>
        <Line label="CVD" title="Bought minus sold volume since the instance started counting. Only its change between two extremes matters.">
          {c.cvd === null ? "–" : <span className={c.cvd > 0 ? "text-buy" : c.cvd < 0 ? "text-sell" : undefined}>{signed(c.cvd)}</span>}
        </Line>
        <Line label="Swing high" title="Last high that price bounced away from. A second touch with diverging CVD is a signal to sell.">
          {c.high === null ? <span className="text-text-secondary">none yet</span> : price(c.high)}
        </Line>
        <Line label="Swing low" title="Last low that price bounced away from. A second touch with diverging CVD is a signal to buy.">
          {c.low === null ? <span className="text-text-secondary">none yet</span> : price(c.low)}
        </Line>
        {c.high !== null && c.low !== null && <Line label="Between them">{(((c.high - c.low) / ((c.high + c.low) / 2)) * 10_000).toFixed(1)} bps</Line>}
      </dl>
      <h3 className="mb-1 mt-3 border-t border-bg-border pt-2 font-ui text-sm text-text-secondary">Trade</h3>
      {c.trade ? (
        <>
          <dl>
            <Line label="Side">
              <span className={c.trade.side === "BUY" ? "text-buy" : "text-sell"}>{c.trade.side === "BUY" ? "long" : "short"}</span>
              {c.trade.closing && <span className="text-warn">, closing</span>}
            </Line>
            <Line label="Entry filled">
              {c.trade.filled === null ? "–" : quantity(c.trade.filled)}
              {c.trade.ordered !== null && <span className="text-text-secondary"> of {quantity(c.trade.ordered)}</span>}
            </Line>
          </dl>
          <table className="mt-1 w-full border-collapse font-data text-sm">
            <caption className="sr-only">Prices the trade watches, highest first</caption>
            <tbody>
              {c.levels.map((l) => (
                <tr key={l.label} className="border-t border-bg-border">
                  <th scope="row" className="py-0.5 text-left font-ui font-normal text-text-secondary">
                    {l.label}
                  </th>
                  <td className={cn("py-0.5 text-right", TEXT[l.tone])}>{price(l.price)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </>
      ) : (
        <p className="font-ui text-sm text-text-secondary">None. It waits for a second touch of one of the extremes.</p>
      )}
    </>
  );
}

// ---------------------------------------------------------------- market making

const REGIME_TONE: Record<string, "ranging" | "trending" | "chaotic"> = { Ranging: "ranging", Trending: "trending", Chaotic: "chaotic" };

function Quote({ value, side, noRoom }: { value: number | null; side: "BUY" | "SELL"; noRoom: string[] }) {
  if (noRoom.includes(side)) return <span className="text-warn">no room</span>;
  if (value === null) return <span className="text-text-secondary">not quoted</span>;
  return <span className={side === "BUY" ? "text-buy" : "text-sell"}>{price(value)}</span>;
}

function Mm({ m }: { m: MmView }) {
  return (
    <>
      <dl className="mb-2">
        <Line label="Regime">{m.regime === null ? "not known yet" : <Badge variant={REGIME_TONE[m.regime] ?? "neutral"}>{m.regime}</Badge>}</Line>
        <Line label="Net position" title="Over all venues">
          {m.net === null ? "–" : <span className={m.net > 0 ? "text-buy" : m.net < 0 ? "text-sell" : undefined}>{signed(m.net)}</span>}
        </Line>
      </dl>
      {m.quotes.length === 0 ? (
        <Note>No venue is quoted now.</Note>
      ) : (
        <table className="w-full border-collapse font-data text-sm">
          <thead className="text-left font-ui text-xs text-text-secondary">
            <tr>
              <th scope="col" className="py-1 pr-2 font-normal">
                Venue
              </th>
              <th scope="col" className="px-1 py-1 text-right font-normal">
                Bid
              </th>
              <th scope="col" className="px-1 py-1 text-right font-normal">
                Ask
              </th>
              <th scope="col" className="py-1 pl-2 text-right font-normal">
                Spread
              </th>
            </tr>
          </thead>
          <tbody>
            {m.quotes.map((q) => (
              <tr key={q.venue} className="border-t border-bg-border">
                <td className="py-1 pr-2">{q.venue}</td>
                <td className="px-1 py-1 text-right">
                  <Quote value={q.bid} side="BUY" noRoom={q.noRoom} />
                </td>
                <td className="px-1 py-1 text-right">
                  <Quote value={q.ask} side="SELL" noRoom={q.noRoom} />
                </td>
                <td className="whitespace-nowrap py-1 pl-2 text-right text-text-secondary">{q.spreadBps === null ? "–" : `${q.spreadBps.toFixed(1)} bps`}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <p className="mt-2 font-ui text-xs text-text-secondary">A venue that is missing here is paused: its book is old, or its quotes were pulled.</p>
    </>
  );
}

// ---------------------------------------------------------------- panel

interface StrategyPanelProps {
  snapshot: unknown;
  at: string | null;
  /** Effective parameters, defaults included. */
  params: Record<string, unknown>;
  hostNow: string | null;
  loading: boolean;
  error: string | null;
  className?: string;
}

export function StrategyPanel({ snapshot, at, params, hostNow, loading, error, className }: StrategyPanelProps) {
  const grid = gridView(snapshot);
  const pairs = pairsView(snapshot, params);
  const cvd = cvdView(snapshot);
  const mm = mmView(snapshot);
  const title = grid ? "Grid levels" : pairs ? "Pair spread" : cvd ? "CVD extremes" : mm ? "Own quotes" : "Strategy view";
  const age = ageS(at, hostNow);
  return (
    <Panel
      title={title}
      className={className}
      footer={at !== null && <span className={cn(age !== null && age > OLD_S && "text-warn")}>As of {age === null ? utcShort(at) : `${uptime(age)} ago`}. Not the live state.</span>}
    >
      {grid ? (
        <Grid g={grid} hostNow={hostNow} />
      ) : pairs ? (
        <Pairs p={pairs} />
      ) : cvd ? (
        <Cvd c={cvd} />
      ) : mm ? (
        <Mm m={mm} />
      ) : (
        <Note tone={error && snapshot == null ? "warn" : "neutral"}>
          {snapshot == null
            ? (error ?? (loading ? "Loading" : "The strategy has not stored its state yet."))
            : "This strategy has no view of its own. Its fields are under Stored state."}
        </Note>
      )}
    </Panel>
  );
}
