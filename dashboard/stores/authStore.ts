/**
 * authStore — single source of truth for the JWT (SPEC §3, ADR-008).
 *
 * Hydrated once from localStorage (`mm_bot_jwt`) via `hydrate()`; every
 * component reads the same state through `useAuth`. A timer auto-logs-out when
 * the JWT `exp` passes; REST clients call `logout()` on any 401.
 * In mock mode (NEXT_PUBLIC_DATA_MODE=mock) login always succeeds with a fake token.
 */
import { create } from "zustand";
import type { LoginResponse } from "@/types";
import { usePairStore } from "@/stores/pairStore";

export const TOKEN_KEY = "mm_bot_jwt";
const DATA_MODE = process.env.NEXT_PUBLIC_DATA_MODE ?? "mock";
const DEFAULT_USERNAME = "operator";

function decodeExp(token: string): number | null {
  try {
    const [, payload] = token.split(".");
    if (!payload) return null;
    const json = atob(payload.replace(/-/g, "+").replace(/_/g, "/"));
    const exp = (JSON.parse(json) as { exp?: number }).exp;
    return typeof exp === "number" ? exp * 1000 : null; // ms epoch
  } catch {
    return null;
  }
}

function readStorage(): string | null {
  try {
    return window.localStorage.getItem(TOKEN_KEY);
  } catch {
    return null;
  }
}
function writeStorage(token: string | null) {
  try {
    if (token) window.localStorage.setItem(TOKEN_KEY, token);
    else window.localStorage.removeItem(TOKEN_KEY);
  } catch {
    /* storage unavailable */
  }
}

interface AuthState {
  token: string | null;
  /** ms epoch of JWT expiry, null if the token carries no exp (mock). */
  expiresAt: number | null;
  /** true once localStorage has been read (client only). */
  hydrated: boolean;
  hydrate: () => void;
  login: (username: string, password: string) => Promise<{ ok: boolean; message?: string }>;
  logout: () => void;
}

let expiryTimer: ReturnType<typeof setTimeout> | null = null;

function scheduleExpiry(expiresAt: number | null, logout: () => void) {
  if (expiryTimer) clearTimeout(expiryTimer);
  expiryTimer = null;
  if (!expiresAt) return;
  // setTimeout caps at ~24.8 days; JWT lifetimes are far below that.
  const ms = Math.max(0, expiresAt - Date.now());
  expiryTimer = setTimeout(logout, ms);
}

export const useAuthStore = create<AuthState>((set, get) => ({
  token: null,
  expiresAt: null,
  hydrated: false,

  hydrate: () => {
    if (get().hydrated || typeof window === "undefined") return;
    const stored = readStorage();
    const exp = stored ? decodeExp(stored) : null;
    if (stored && (exp === null || exp > Date.now())) {
      set({ token: stored, expiresAt: exp, hydrated: true });
      scheduleExpiry(exp, get().logout);
    } else {
      if (stored) writeStorage(null);
      set({ token: null, expiresAt: null, hydrated: true });
    }
  },

  login: async (username, password) => {
    const user = username.trim() || DEFAULT_USERNAME;
    if (DATA_MODE === "mock") {
      const fakeToken = `mock.${btoa(JSON.stringify({ sub: user, mock: true }))}.signature`;
      writeStorage(fakeToken);
      set({ token: fakeToken, expiresAt: null, hydrated: true });
      return { ok: true };
    }
    try {
      const apiUrl = usePairStore.getState().selected.api;
      const res = await fetch(`${apiUrl}/api/login`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ username: user, password }),
      });
      if (!res.ok) {
        return { ok: false, message: res.status === 401 ? "Invalid credentials" : "Login failed" };
      }
      const data = (await res.json()) as LoginResponse;
      const exp = decodeExp(data.token);
      writeStorage(data.token);
      set({ token: data.token, expiresAt: exp, hydrated: true });
      scheduleExpiry(exp, get().logout);
      return { ok: true };
    } catch {
      return { ok: false, message: "Network error" };
    }
  },

  logout: () => {
    if (expiryTimer) clearTimeout(expiryTimer);
    expiryTimer = null;
    writeStorage(null);
    if (get().token !== null) set({ token: null, expiresAt: null });
  },
}));

/** Authorization header for the current token (empty object if none). */
export function authHeaders(): Record<string, string> {
  const t = useAuthStore.getState().token;
  return t ? { Authorization: `Bearer ${t}` } : {};
}
