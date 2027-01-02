/**
 * TERM-04 alerts of the terminal: the list with a form (workspace widget
 * `alerts`) and the chart tool (lines of the armed alerts, add one with a click).
 * The server keeps them and fires them with the page closed; the banner and the
 * sound work without this widget. An alert never sends an order.
 */
"use client";

import { useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from "react";
import { LineStyle, type IChartApi, type IPriceLine, type ISeriesApi } from "lightweight-charts";
import { COLORS } from "@/components/charts/chartTheme";
import { AlertMarkLayer } from "@/components/terminal/alertMarkLayer";
import { usePosCalc } from "@/components/terminal/PositionCalc";
import { addAlert, alertCommand, currentInstrument, decimalsOf, setAlertSound, useTmStore } from "@/lib/tmApi";
import { alertBody, alertText, linePrice, placeMarks, type AlertForm, type AlertKind } from "@/lib/tmAlerts";
import { cn } from "@/lib/utils";
import type { TmAlert } from "@/types";

const KINDS: [AlertKind, string, string][] = [
  ["price", "Price", "The last trade reaches or crosses the price"],
  ["level", "Near level", "The last trade comes near the price, or jumps over it"],
  ["density", "Density", "A new big density near the price has stood for some seconds; step and thresholds are those of the ladder now"],
];
const EMPTY: AlertForm = { kind: "price", price: "", near: "10", unit: "ticks", pct: "0.5", secs: "10", hugeOnly: false, note: "" };
/** UTC, like the chart. */
const time = (ms: number) => new Date(ms).toISOString().slice(5, 19).replace("T", " ");

const field = "min-w-0 rounded border border-bg-border bg-bg-primary px-1.5 py-0.5 font-data text-text-primary";
/** Buttons never take the focus: Space and the letters stay trading hotkeys. */
const noFocus = (e: MouseEvent) => e.preventDefault();
const chip = "rounded border border-bg-border px-2 py-0.5 text-text-secondary hover:text-text-primary disabled:opacity-40";

function Row({ a }: { a: TmAlert }) {
  const setSymbol = useTmStore((s) => s.setSymbol);
  const current = useTmStore((s) => s.symbol);
  return (
    <li className="flex items-start gap-2 border-b border-bg-border px-2 py-1" data-alert={a.armed ? "armed" : "fired"}>
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-baseline gap-x-2">
          <button type="button" onMouseDown={noFocus} title={`Open ${a.symbol}`} className="font-data text-text-primary hover:underline" onClick={() => a.symbol !== current && setSymbol(a.symbol)}>
            {a.symbol}
          </button>
          <span className="text-text-secondary">{alertText(a)}</span>
          {a.armed && a.watched && <span className="text-buy">armed</span>}
          {a.armed && !a.watched && (
            <span className="text-sell" title="The server has no feed of this symbol yet, so the alert cannot fire">
              armed, no feed
            </span>
          )}
        </div>
        {!a.armed && a.fired_at !== null && (
          <div className="text-warn">
            {time(a.fired_at)} {a.text}
          </div>
        )}
        {a.note && <div className="truncate text-text-muted">{a.note}</div>}
      </div>
      {!a.armed && (
        <button type="button" onMouseDown={noFocus} className={chip} title="Wait for it again, from the price now" onClick={() => void alertCommand("arm", a.id)}>
          Arm
        </button>
      )}
      <button type="button" onMouseDown={noFocus} aria-label="Delete alert" title="Delete" className={chip} onClick={() => void alertCommand("delete", a.id)}>
        ✕
      </button>
    </li>
  );
}

/**
 * What has fired, over the page until it is closed. Outside the page flow: an
 * alert comes unasked, and the ladder must not move under the mouse.
 */
export function AlertBanner() {
  const news = useTmStore((s) => s.alertNews);
  if (news.length === 0) return null;
  return (
    <div role="alert" className="fixed left-1/2 top-1 z-50 flex w-max max-w-[60vw] -translate-x-1/2 items-start gap-2 rounded border border-warn bg-bg-secondary px-2 py-1 font-data text-xs text-warn">
      <div className="min-w-0 break-words">
        {news.slice(-3).map((t, i) => (
          <div key={i}>{t}</div>
        ))}
        {news.length > 3 && <div className="text-text-muted">and {news.length - 3} earlier</div>}
      </div>
      <button type="button" aria-label="Close" onMouseDown={noFocus} className={chip} onClick={() => useTmStore.setState({ alertNews: [] })}>
        ✕
      </button>
    </div>
  );
}

export function Alerts() {
  const alerts = useTmStore((s) => s.alerts);
  const symbol = useTmStore((s) => s.symbol);
  const sound = useTmStore((s) => s.alertSound);
  const stepMult = useTmStore((s) => s.stepMult);
  const dens = useTmStore((s) => s.densCfg);
  useTmStore((s) => s.instruments); // re-render when the instruments arrive
  const [f, setF] = useState<AlertForm>(EMPTY);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const set = (p: Partial<AlertForm>) => setF((x) => ({ ...x, ...p }));
  const tick = currentInstrument()?.tick;
  useEffect(() => setError(null), [symbol]);

  const submit = async () => {
    const body = alertBody(f, { step: stepMult, density: { mode: dens.mode, big: dens.big, huge: dens.huge } });
    if (typeof body === "string") return setError(body);
    setBusy(true);
    const e = await addAlert(symbol, body);
    setBusy(false);
    setError(e);
    if (e === null) set({ note: "" });
  };

  if (alerts === null) return <div className="p-3 text-sm text-text-muted">No alerts from the terminal (unreachable, or older than this page).</div>;
  // Fired ones first, newest first, then the armed ones.
  const list = [...alerts].sort((a, b) => Number(a.armed) - Number(b.armed) || (b.fired_at ?? b.created) - (a.fired_at ?? a.created));
  return (
    <div className="flex h-full flex-col overflow-y-auto text-xs font-ui">
      <form
        className="flex flex-wrap items-center gap-1.5 border-b border-bg-border p-2"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <select aria-label="Alert kind" title={KINDS.find(([k]) => k === f.kind)?.[2]} value={f.kind} onChange={(e) => set({ kind: e.target.value as AlertKind })} className={field}>
          {KINDS.map(([k, label]) => (
            <option key={k} value={k}>
              {label}
            </option>
          ))}
        </select>
        {f.kind !== "density" && (
          <input aria-label="Alert price" placeholder="price" type="number" step={tick ?? "any"} min="0" value={f.price} onChange={(e) => set({ price: e.target.value })} className={cn(field, "w-24")} />
        )}
        {f.kind === "level" && (
          <>
            <input aria-label="Distance" type="number" step="any" min="0" value={f.near} onChange={(e) => set({ near: e.target.value })} className={cn(field, "w-14")} />
            <select aria-label="Distance unit" value={f.unit} onChange={(e) => set({ unit: e.target.value as AlertForm["unit"] })} className={field}>
              <option value="ticks">ticks</option>
              <option value="%">%</option>
            </select>
          </>
        )}
        {f.kind === "density" && (
          <>
            <label className="flex items-center gap-1 text-text-muted">
              within
              <input aria-label="Distance from the price, %" type="number" step="any" min="0" value={f.pct} onChange={(e) => set({ pct: e.target.value })} className={cn(field, "w-14")} />%
            </label>
            <label className="flex items-center gap-1 text-text-muted">
              for
              <input aria-label="Seconds it stands" type="number" step="1" min="0" value={f.secs} onChange={(e) => set({ secs: e.target.value })} className={cn(field, "w-14")} />s
            </label>
            <label className="flex items-center gap-1 text-text-muted">
              <input type="checkbox" checked={f.hugeOnly} onChange={(e) => set({ hugeOnly: e.target.checked })} />
              huge only
            </label>
          </>
        )}
        <input aria-label="Note" placeholder="note" maxLength={200} value={f.note} onChange={(e) => set({ note: e.target.value })} className={cn(field, "w-28 flex-1")} />
        <button type="submit" disabled={busy} className={chip}>
          Add · {symbol}
        </button>
        <label className="ml-auto flex items-center gap-1 text-text-muted">
          <input type="checkbox" checked={sound} onChange={(e) => setAlertSound(e.target.checked)} />
          sound
        </label>
        {error && (
          <div role="alert" className="w-full text-sell">
            {error}
          </div>
        )}
      </form>
      {list.length === 0 ? (
        <div className="p-3 text-text-muted">No alerts. Add one here, or with “+ Alert” on a chart.</div>
      ) : (
        <ul>
          {list.map((a) => (
            <Row key={a.id} a={a} />
          ))}
        </ul>
      )}
    </div>
  );
}

/** Height of the label at an alert line, px (`h-4`). */
const MARK_H = 16;
/** A delete moves the labels beside it: the second click of a double click must not take the next alert. */
const DELETE_PAUSE_MS = 500;

/**
 * Lines of the armed alerts on a chart, each with a label that deletes it
 * (TERM-08), and the "+ Alert" button: the next click on the chart is the price.
 */
export function useAlertTool(symbol: string, box: RefObject<HTMLDivElement | null>, chart: RefObject<IChartApi | null>, series: RefObject<ISeriesApi<"Candlestick"> | null>): ReactNode {
  const alerts = useTmStore((s) => s.alerts);
  const [picking, setPicking] = useState(false);
  const calcPicks = usePosCalc((s) => s.picking.length > 0 && s.symbol === symbol);
  const lines = useRef<IPriceLine[]>([]);
  const marks = useMemo(() => (alerts ?? []).flatMap((a) => {
    const price = linePrice(a, symbol);
    return price === null ? [] : [{ a, price }];
  }), [alerts, symbol]);
  /** Read by the painter, which outlives a render. */
  const marksNow = useRef(marks);
  marksNow.current = marks;
  const labels = useRef(new Map<string, HTMLButtonElement>());
  const layer = useRef<AlertMarkLayer | null>(null);
  const deletedAt = useRef(0);

  // The labels follow their lines: placed each time the chart paints.
  useEffect(() => {
    const c = series.current;
    if (!c) return;
    const painted = new AlertMarkLayer((width, height) => {
      const list = marksNow.current.flatMap(({ a, price }) => {
        const el = labels.current.get(a.id);
        return el ? [{ el, y: c.priceToCoordinate(price) as number | null, w: el.offsetWidth }] : [];
      });
      placeMarks(list, MARK_H, height).forEach((right, i) => {
        const { el, y } = list[i];
        el.style.visibility = right === null ? "hidden" : "visible";
        if (right !== null) el.style.transform = `translate(calc(${width - right}px - 100%), calc(${y}px - 50%))`;
      });
    });
    c.attachPrimitive(painted);
    layer.current = painted;
    return () => {
      layer.current = null;
      // the latest value on purpose: on unmount the chart is already gone, and its series with it
      // eslint-disable-next-line react-hooks/exhaustive-deps
      if (chart.current) c.detachPrimitive(painted);
    };
  }, [chart, series]);

  useEffect(() => {
    const c = series.current;
    if (!c) return;
    lines.current.forEach((l) => c.removePriceLine(l));
    lines.current = marks.map(({ price }) => c.createPriceLine({ price, color: COLORS.warn, lineWidth: 1, lineStyle: LineStyle.Dotted, axisLabelVisible: true, title: "" }));
    layer.current?.redraw();
  }, [marks, series]);

  const remove = async (a: TmAlert) => {
    if (Date.now() - deletedAt.current < DELETE_PAUSE_MS) return;
    deletedAt.current = Date.now();
    if (await alertCommand("delete", a.id)) useTmStore.getState().say(`Alert deleted: ${a.symbol} ${alertText(a)}`, "ok");
  };

  useEffect(() => {
    const el = box.current;
    if (!picking || !el) return;
    const down = (e: globalThis.MouseEvent) => {
      if (e.button !== 0 || !el.contains(e.target as Node)) return;
      const c = chart.current;
      const r = el.getBoundingClientRect();
      const [x, y] = [e.clientX - r.left, e.clientY - r.top];
      if (!c || x >= c.timeScale().width() || y >= r.height - c.timeScale().height()) return;
      e.stopPropagation();
      e.preventDefault();
      setPicking(false);
      const p = series.current?.coordinateToPrice(y) ?? null;
      const tick = useTmStore.getState().instruments.find((i) => i.symbol === symbol)?.tick;
      if (p === null || !tick) return;
      const price = (Math.round(p / Number(tick)) * Number(tick)).toFixed(decimalsOf(tick));
      void addAlert(symbol, { kind: "price", price }).then((err) => useTmStore.getState().say(err ? `Alert: ${err}` : `Alert at ${symbol} ${price}`, err ? "err" : "ok"));
    };
    const key = (e: KeyboardEvent) => e.key === "Escape" && setPicking(false);
    const move = () => {
      el.style.cursor = "crosshair";
    };
    // On the window: before the drawings and the position tool, which listen on the chart. This click is the price, whatever lies under it.
    window.addEventListener("mousedown", down, true);
    window.addEventListener("mousemove", move);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("mousedown", down, true);
      window.removeEventListener("mousemove", move);
      window.removeEventListener("keydown", key);
      el.style.cursor = "";
    };
  }, [picking, symbol, box, chart, series]);

  if (alerts === null) return null;
  return (
    <>
    {/* While a click on the chart means a price or a drawing, it goes through the labels. */}
    <div className={cn("pointer-events-none absolute inset-0 z-[5] overflow-hidden", !picking && !calcPicks && "[&>button]:pointer-events-auto peer-[[data-drawing]]:[&>button]:pointer-events-none")}>
      {marks.map(({ a }) => (
        <button
          key={a.id}
          ref={(el) => {
            if (el) labels.current.set(a.id, el);
            else labels.current.delete(a.id);
          }}
          type="button"
          data-alert-mark={a.id}
          aria-label={`Delete alert: ${alertText(a)}`}
          title={`Delete this alert: ${alertText(a)}${a.note ? ` (${a.note})` : ""}`}
          onMouseDown={noFocus}
          onClick={() => void remove(a)}
          className="invisible absolute left-0 top-0 flex h-4 items-center gap-1 whitespace-nowrap rounded-sm border border-warn bg-bg-secondary px-1 font-ui text-[10px] leading-none text-warn hover:bg-warn hover:text-bg-primary"
        >
          ALERT{a.kind === "level" && ` ±${a.ticks !== null ? `${a.ticks}t` : `${a.pct}%`}`} <span aria-hidden>✕</span>
        </button>
      ))}
    </div>
    <button
      type="button"
      aria-pressed={picking}
      title="Add a price alert: click its price on the chart (Esc: cancel)"
      onMouseDown={noFocus}
      onClick={() => setPicking(!picking)}
      className={cn("absolute left-1 top-7 z-10 rounded bg-bg-secondary/80 px-1.5 text-[11px] font-ui leading-5 text-text-muted hover:text-text-primary", picking && "bg-bg-tertiary text-text-primary")}
    >
      {picking ? "click a price…" : "+ Alert"}
    </button>
    </>
  );
}
