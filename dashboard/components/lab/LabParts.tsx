/** Small shared pieces of the lab pages: verdict badge, disclaimer, power note, banners. */
import Link from "next/link";
import { Badge, type BadgeVariant } from "@/components/ui/Badge";
import { DISCLAIMER, powerSentence, verdictLabel, verdictTone, type LabTone } from "@/lib/labFormat";
import { cn } from "@/lib/utils";
import type { LabMetrics } from "@/types/lab";

export const TONE_TEXT: Record<LabTone, string> = {
  buy: "text-buy",
  sell: "text-sell",
  warn: "text-warn",
  info: "text-info",
  neutral: "text-text-primary",
};

export function VerdictBadge({ verdict, className }: { verdict: string | null | undefined; className?: string }) {
  return (
    <Badge variant={verdictTone(verdict) as BadgeVariant} className={className}>
      {verdictLabel(verdict)}
    </Badge>
  );
}

/** The two views of a page, kept in `?view=`; the first one is the bare path. */
export function ViewTabs({ label, tabs, active }: { label: string; tabs: { key: string; href: string; text: string }[]; active: string }) {
  return (
    <nav aria-label={label} className="flex shrink-0 gap-1">
      {tabs.map((t) => (
        <Link
          key={t.key}
          href={t.href}
          aria-current={t.key === active ? "page" : undefined}
          className={cn("rounded-sm border px-2.5 py-1 font-ui text-sm", t.key === active ? "border-info bg-bg-tertiary text-text-primary" : "border-bg-border text-text-secondary hover:bg-bg-tertiary")}
        >
          {t.text}
        </Link>
      ))}
    </nav>
  );
}

export function Disclaimer() {
  return <footer className="mt-auto px-0.5 py-1 font-ui text-sm text-text-secondary">{DISCLAIMER}</footer>;
}

/** What the sample could and could not show. Shown above the numbers it qualifies. */
export function PowerNote({ metrics, className }: { metrics: Pick<LabMetrics, "mde_bps" | "oos_trades">; className?: string }) {
  return (
    <p role="note" className={cn("border-l-2 border-info bg-bg-secondary px-2.5 py-2 font-ui text-sm text-text-secondary", className)}>
      {powerSentence(metrics)}
    </p>
  );
}

/** The power sentence of the board: it cannot name one number, so it points at the column. */
export function BoardPowerNote() {
  return (
    <p role="note" className="border-l-2 border-info bg-bg-secondary px-2.5 py-2 font-ui text-sm text-text-secondary">
      Read every row next to “Min. detectable bps”: an edge smaller than that would have been missed by the sample, so “no evidence” is not evidence of no edge. Net bps are after
      fees at the retail tier.
    </p>
  );
}

export function Banner({ tone, children }: { tone: "warn" | "sell" | "info"; children: React.ReactNode }) {
  const border = tone === "sell" ? "border-sell bg-sell/10" : tone === "warn" ? "border-warn bg-warn/10" : "border-info bg-bg-secondary";
  return (
    <div role="alert" className={cn("border-l-2 px-2.5 py-2 font-ui text-sm text-text-primary", border)}>
      {children}
    </div>
  );
}

export function Panel({ title, children, className }: { title: string; children: React.ReactNode; className?: string }) {
  return (
    <section className={cn("rounded-sm border border-bg-border bg-bg-secondary", className)}>
      <h2 className="border-b border-bg-border px-2.5 py-1.5 font-ui text-xs font-semibold uppercase tracking-wide text-text-secondary">{title}</h2>
      <div className="p-2.5">{children}</div>
    </section>
  );
}
