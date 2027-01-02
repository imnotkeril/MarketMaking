/**
 * BotDownNote — the pages that show the bot's data say so when it does not
 * answer (TERM-06: one can log in while the bot is stopped). "Does not answer"
 * is the OFFLINE state of its WebSocket. Lab has its own note.
 */
"use client";

import { usePathname } from "next/navigation";
import { useConnectionStore } from "@/stores/connectionStore";
import { usePairStore } from "@/stores/pairStore";

const BOT_PAGES = ["/", "/analytics", "/microstructure", "/pnl", "/replay", "/health", "/audit", "/research", "/config"];

export function BotDownNote() {
  const pathname = usePathname();
  const offline = useConnectionStore((s) => s.status !== "open" && s.attempt >= 3);
  const api = usePairStore((s) => s.selected.api);
  if (!offline || !BOT_PAGES.includes(pathname)) return null;
  return (
    <div role="status" className="font-data text-xs text-warn border-b border-warn/40 bg-warn/10 px-3 py-1.5">
      The bot does not answer ({api}). This page shows its data, so it does not update until the bot runs. Terminal,
      Strategies and Data work without it.
    </div>
  );
}
