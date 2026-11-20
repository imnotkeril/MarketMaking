/**
 * useAuth — JWT storage + login/logout (SPEC §3, ADR-008).
 *
 * Single-user password login -> JWT (1h expiry). Token persisted in
 * localStorage. In mock mode (NEXT_PUBLIC_DATA_MODE=mock) login always
 * succeeds and issues a fake token so the dashboard is viewable without
 * a backend.
 */
"use client";

import { useCallback, useEffect, useState } from "react";
import type { LoginResponse } from "@/types";
import { usePairStore } from "@/stores/pairStore";

const TOKEN_KEY = "mm_bot_jwt";
const DATA_MODE = process.env.NEXT_PUBLIC_DATA_MODE ?? "mock";

interface DecodedToken {
  exp?: number; // unix seconds
}

function decodeJwtPayload(token: string): DecodedToken | null {
  try {
    const [, payload] = token.split(".");
    if (!payload) return null;
    const json = atob(payload.replace(/-/g, "+").replace(/_/g, "/"));
    return JSON.parse(json) as DecodedToken;
  } catch {
    return null;
  }
}

function isExpired(token: string): boolean {
  const decoded = decodeJwtPayload(token);
  if (!decoded?.exp) return false; // mock tokens have no exp -> treat as valid
  return decoded.exp * 1000 < Date.now();
}

export function useAuth() {
  const [token, setToken] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    const stored = typeof window !== "undefined" ? window.localStorage.getItem(TOKEN_KEY) : null;
    if (stored && !isExpired(stored)) {
      setToken(stored);
    } else if (stored) {
      window.localStorage.removeItem(TOKEN_KEY);
    }
    setLoading(false);
  }, []);

  const login = useCallback(async (username: string, password: string): Promise<{ ok: boolean; message?: string }> => {
    if (DATA_MODE === "mock") {
      const fakeToken = `mock.${btoa(JSON.stringify({ sub: username, mock: true }))}.signature`;
      window.localStorage.setItem(TOKEN_KEY, fakeToken);
      setToken(fakeToken);
      return { ok: true };
    }

    try {
      const apiUrl = usePairStore.getState().selected.api;
      const res = await fetch(`${apiUrl}/api/login`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ username, password }),
      });
      if (!res.ok) {
        return { ok: false, message: res.status === 401 ? "Invalid credentials" : "Login failed" };
      }
      const data = (await res.json()) as LoginResponse;
      window.localStorage.setItem(TOKEN_KEY, data.token);
      setToken(data.token);
      return { ok: true };
    } catch {
      return { ok: false, message: "Network error" };
    }
  }, []);

  const logout = useCallback(() => {
    window.localStorage.removeItem(TOKEN_KEY);
    setToken(null);
  }, []);

  return { token, loading, isAuthenticated: !!token, login, logout };
}
