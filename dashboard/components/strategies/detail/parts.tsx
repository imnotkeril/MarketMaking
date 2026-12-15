/** Small pieces shared by the panels of the instance page. */
"use client";

import { cn } from "@/lib/utils";
import type { StTone } from "@/lib/stFormat";

export const TEXT: Record<StTone, string> = { buy: "text-buy", sell: "text-sell", warn: "text-warn", info: "text-info", neutral: "text-text-secondary" };

interface PanelProps {
  title: string;
  aside?: React.ReactNode;
  footer?: React.ReactNode;
  className?: string;
  bodyClass?: string;
  children: React.ReactNode;
}

export function Panel({ title, aside, footer, className, bodyClass, children }: PanelProps) {
  return (
    <section className={cn("panel min-w-0", className)} aria-label={title}>
      <div className="panel-header flex-wrap gap-x-3 gap-y-1.5">
        <h2 className="panel-title">{title}</h2>
        {aside}
      </div>
      <div className={cn("panel-body", bodyClass)}>{children}</div>
      {footer && <div className="panel-footer !text-text-secondary">{footer}</div>}
    </section>
  );
}

/** Centered line for a panel without content: what is missing, and why. */
export function Note({ children, tone = "neutral" }: { children: React.ReactNode; tone?: StTone }) {
  return <p className={cn("flex min-h-[4rem] items-center justify-center px-3 py-4 text-center font-ui text-sm", TEXT[tone])}>{children}</p>;
}

interface ChoiceProps<T extends string> {
  label: string;
  value: T;
  options: readonly { v: T; text: string }[];
  onChange: (v: T) => void;
}

export function Choice<T extends string>({ label, value, options, onChange }: ChoiceProps<T>) {
  return (
    <div role="group" aria-label={label} className="flex overflow-hidden rounded-sm border border-bg-border">
      {options.map((o) => (
        <button
          key={o.v}
          type="button"
          aria-pressed={value === o.v}
          onClick={() => onChange(o.v)}
          className={cn("px-2 py-1 font-data text-xs transition-colors", value === o.v ? "bg-bg-tertiary text-text-primary" : "text-text-secondary hover:bg-bg-tertiary/60 hover:text-text-primary")}
        >
          {o.text}
        </button>
      ))}
    </div>
  );
}

/** Label left, value right. Inside a <dl>. */
export function Line({ label, title, children }: { label: React.ReactNode; title?: string; children: React.ReactNode }) {
  return (
    <div className="flex items-baseline justify-between gap-3 py-0.5" title={title}>
      <dt className="shrink-0 font-ui text-sm text-text-secondary">{label}</dt>
      <dd className="min-w-0 break-words text-right font-data text-sm text-text-primary">{children}</dd>
    </div>
  );
}

/** Bar from the middle: right for a gain, left for a loss. `max` is the largest amount of the group. */
export function Diverging({ value, max }: { value: number | null; max: number }) {
  const width = !value || !(max > 0) ? 0 : Math.max(1, (Math.abs(value) / max) * 50);
  return (
    <div className="relative h-3 min-w-[48px] flex-1" aria-hidden>
      <div className="absolute inset-y-0 left-1/2 w-px bg-bg-border" />
      {width > 0 && value !== null && <div className={cn("absolute inset-y-0", value > 0 ? "left-1/2 bg-buy/60" : "right-1/2 bg-sell/60")} style={{ width: `${width}%` }} />}
    </div>
  );
}
