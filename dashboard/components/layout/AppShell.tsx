/**
 * AppShell — the top-level client wiring that was missing (ADR-008/-009).
 *
 * Responsibilities:
 *  - obtain the JWT via useAuth (localStorage-backed),
 *  - open the live WebSocket via useWebSocket(token) so panel stores receive
 *    data (without this, every panel renders empty),
 *  - gate access: redirect unauthenticated users to /login.
 *
 * Mounted once in the root layout so the connection lives for the whole app.
 */
"use client";

import { useEffect, useRef } from "react";
import { usePathname, useRouter } from "next/navigation";
import { useAuth } from "@/hooks/useAuth";
import { useWebSocket } from "@/hooks/useWebSocket";
import { backfillStores } from "@/lib/historyApi";

export function AppShell({ children }: { children: React.ReactNode }) {
  const { token, loading, isAuthenticated } = useAuth();
  const router = useRouter();
  const pathname = usePathname();
  const backfilledRef = useRef(false);

  // Opens the WS when a token is present; no-ops while token is null (it will
  // reconnect automatically once useAuth resolves a stored/new token).
  useWebSocket(token);

  // One-shot 24h backfill once authenticated, so panels open with history.
  useEffect(() => {
    if (isAuthenticated && !backfilledRef.current) {
      backfilledRef.current = true;
      void backfillStores(24);
    }
  }, [isAuthenticated]);

  useEffect(() => {
    if (!loading && !isAuthenticated && pathname !== "/login") {
      router.replace("/login");
    }
  }, [loading, isAuthenticated, pathname, router]);

  return <>{children}</>;
}
