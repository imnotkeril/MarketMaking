/**
 * NavBar — primary navigation (§9.2); Research added in S4, Polymarket in S5, Screener and Arbitrage in S6, Data in F1, Terminal in F2, Strategies in F3. Present on all pages.
 * All 8 pages are implemented (originally stubbed in the MVP, SPEC §6).
 */
"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { cn } from "@/lib/utils";

const NAV_ITEMS = [
  { href: "/", label: "Live" },
  { href: "/analytics", label: "Analytics" },
  { href: "/microstructure", label: "Microstructure" },
  { href: "/pnl", label: "P&L" },
  { href: "/replay", label: "Replay" },
  { href: "/health", label: "Health" },
  { href: "/audit", label: "Audit" },
  { href: "/research", label: "Research" },
  { href: "/polymarket", label: "Polymarket" },
  { href: "/screener", label: "Screener" },
  { href: "/arbitrage", label: "Arbitrage" },
  { href: "/data", label: "Data" },
  { href: "/terminal", label: "Terminal" },
  { href: "/strategies", label: "Strategies" },
  { href: "/lab", label: "Lab" },
  { href: "/config", label: "Config" },
] as const;

export function NavBar() {
  const pathname = usePathname();

  return (
    <nav className="flex items-center gap-1 px-3 h-8 bg-bg-primary border-b border-bg-border shrink-0 overflow-x-auto">
      {NAV_ITEMS.map((item) => {
        const active = pathname === item.href;
        return (
          <Link
            key={item.href}
            href={item.href}
            className={cn(
              "font-ui text-xs uppercase tracking-wide px-2.5 py-1 rounded-sm transition-colors whitespace-nowrap",
              active
                ? "bg-bg-tertiary text-text-primary border border-bg-border"
                : "text-text-muted hover:text-text-secondary hover:bg-bg-secondary",
            )}
          >
            {item.label}
          </Link>
        );
      })}
    </nav>
  );
}
