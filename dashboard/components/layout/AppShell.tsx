/**
 * AppShell — top-level client wiring (ADR-008/-009).
 *
 *  - reads the shared auth state (authStore, hydrated once from localStorage),
 *  - opens the live WebSocket via useWebSocket(token) so panel stores receive
 *    data; backfill of history runs from the hook on every (re)connect,
 *  - gates access: redirect unauthenticated users to /login.
 *
 * Mounted once in the root layout so the connection lives for the whole app.
 */
"use client";

import { useEffect } from "react";
import { usePathname, useRouter } from "next/navigation";
import { useAuth } from "@/hooks/useAuth";
import { useWebSocket } from "@/hooks/useWebSocket";
import { usePairStore } from "@/stores/pairStore";

export function AppShell({ children }: { children: React.ReactNode }) {
  const { token, loading, isAuthenticated } = useAuth();
  const router = useRouter();
  const pathname = usePathname();

  // Apply the saved pair after mount (same first render as the server).
  useEffect(() => {
    usePairStore.getState().hydrate();
  }, []);

  // Opens the WS when a token is present; closes it on logout.
  useWebSocket(token);

  useEffect(() => {
    if (!loading && !isAuthenticated && pathname !== "/login") {
      router.replace("/login");
    }
  }, [loading, isAuthenticated, pathname, router]);

  return <>{children}</>;
}
