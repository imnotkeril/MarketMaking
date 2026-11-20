/**
 * Login page (SPEC §3 / ADR-008).
 * Single-user password login -> JWT via useAuth(). In mock mode any
 * username/password succeeds. On success, redirect to "/".
 */
"use client";

import { useEffect, useState, type FormEvent } from "react";
import { useRouter } from "next/navigation";
import { useAuth } from "@/hooks/useAuth";

const DATA_MODE = process.env.NEXT_PUBLIC_DATA_MODE ?? "mock";

export default function LoginPage() {
  const { login, isAuthenticated, loading } = useAuth();
  const router = useRouter();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!loading && isAuthenticated) {
      router.replace("/");
    }
  }, [loading, isAuthenticated, router]);

  async function handleSubmit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    setError(null);
    setSubmitting(true);
    const result = await login(username, password);
    setSubmitting(false);
    if (result.ok) {
      router.replace("/");
    } else {
      setError(result.message ?? "Login failed");
    }
  }

  return (
    <div className="flex min-h-[calc(100vh-7rem)] items-center justify-center p-4">
      <div className="panel w-full max-w-sm">
        <div className="panel-header">
          <h3 className="panel-title">MM Bot Login</h3>
        </div>
        <div className="panel-body">
          <form onSubmit={handleSubmit} className="flex flex-col gap-3 py-2">
            <div className="flex flex-col gap-1">
              <label htmlFor="username" className="font-ui text-xs uppercase tracking-wide text-text-muted">
                Username
              </label>
              <input
                id="username"
                name="username"
                type="text"
                autoComplete="username"
                value={username}
                onChange={(e) => setUsername(e.target.value)}
                className="bg-bg-tertiary border border-bg-border rounded-sm px-2 py-1.5 font-data text-sm text-text-primary focus:outline-none focus:border-info"
                placeholder="operator"
                required
              />
            </div>
            <div className="flex flex-col gap-1">
              <label htmlFor="password" className="font-ui text-xs uppercase tracking-wide text-text-muted">
                Password
              </label>
              <input
                id="password"
                name="password"
                type="password"
                autoComplete="current-password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                className="bg-bg-tertiary border border-bg-border rounded-sm px-2 py-1.5 font-data text-sm text-text-primary focus:outline-none focus:border-info"
                placeholder="********"
                required
              />
            </div>

            {error && (
              <div className="font-data text-xs text-sell border border-sell/40 bg-sell/10 rounded-sm px-2 py-1.5">
                {error}
              </div>
            )}

            {DATA_MODE === "mock" && (
              <div className="font-data text-xs text-info border border-info/40 bg-info/10 rounded-sm px-2 py-1.5">
                Mock mode: any username/password is accepted.
              </div>
            )}

            <button
              type="submit"
              disabled={submitting}
              className="mt-1 bg-info/10 border border-info/50 text-info font-ui text-sm uppercase tracking-wide rounded-sm px-3 py-2 hover:bg-info/20 transition-colors disabled:opacity-50"
            >
              {submitting ? "Signing in..." : "Sign In"}
            </button>
          </form>
        </div>
        <div className="panel-footer">ETH/USDC Market-Making Bot &mdash; Paper Trading</div>
      </div>
    </div>
  );
}
