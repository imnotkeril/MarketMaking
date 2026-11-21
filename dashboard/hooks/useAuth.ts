/**
 * useAuth — thin selector over the shared authStore so every component sees
 * the same token (fixes the per-hook state / redirect loop).
 */
"use client";

import { useEffect } from "react";
import { useAuthStore } from "@/stores/authStore";

export function useAuth() {
  const token = useAuthStore((s) => s.token);
  const hydrated = useAuthStore((s) => s.hydrated);
  const login = useAuthStore((s) => s.login);
  const logout = useAuthStore((s) => s.logout);

  useEffect(() => {
    useAuthStore.getState().hydrate();
  }, []);

  return { token, loading: !hydrated, isAuthenticated: !!token, login, logout };
}
