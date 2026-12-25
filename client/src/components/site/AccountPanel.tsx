import { useEffect, useState, type FormEvent } from "react";

import { siteApi, SiteApiError, type SiteEconomy, type SiteUser } from "../../services/siteClient";

export interface AccountPanelProps {
  onAuthChange?: (user: SiteUser | null) => void;
}

/**
 * Minimal handle+password account box. Signing up grants the starter library
 * (3 packs + wildcards), so a new player can play a premade queue before ever
 * building a deck.
 */
export function AccountPanel({ onAuthChange }: AccountPanelProps) {
  const [user, setUser] = useState<SiteUser | null>(null);
  const [economy, setEconomy] = useState<SiteEconomy | null>(null);
  const [mode, setMode] = useState<"login" | "signup">("login");
  const [handle, setHandle] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const applyUser = (next: SiteUser | null) => {
    setUser(next);
    onAuthChange?.(next);
  };

  useEffect(() => {
    let cancelled = false;
    siteApi
      .me()
      .then(async (res) => {
        if (cancelled) return;
        applyUser(res.user);
        const econ = await siteApi.economy().catch(() => null);
        if (!cancelled) setEconomy(econ);
      })
      .catch(() => {
        /* signed out, or the API is unreachable: the signup form still works */
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setBusy(true);
    try {
      const res = mode === "signup" ? await siteApi.signup({ handle, password }) : await siteApi.login({ handle, password });
      applyUser(res.user);
      setPassword("");
      const econ = await siteApi.economy().catch(() => null);
      setEconomy(econ);
    } catch (err) {
      setError(err instanceof SiteApiError ? err.message : "Could not reach the site API");
    } finally {
      setBusy(false);
    }
  };

  const logout = async () => {
    setBusy(true);
    setError(null);
    try {
      await siteApi.logout();
    } catch {
      /* clearing the local session state is still right */
    }
    applyUser(null);
    setEconomy(null);
    setBusy(false);
  };

  if (user) {
    return (
      <section aria-label="Account" data-testid="account-panel" className="rounded-xl border border-slate-800 bg-slate-900/60 p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <div className="text-xs uppercase tracking-wider text-slate-400">Signed in</div>
            <div className="font-semibold text-white">@{user.handle}</div>
          </div>
          <button
            type="button"
            onClick={logout}
            disabled={busy}
            className="rounded-md border border-slate-700 px-3 py-1.5 text-xs text-slate-200 hover:bg-slate-800 disabled:opacity-50"
          >
            Log out
          </button>
        </div>
        {economy && (
          <div className="mt-3 flex flex-wrap gap-3 text-xs text-slate-300">
            <span>Packs: {economy.packs.reduce((sum, entry) => sum + entry.count, 0)}</span>
            <span>Wildcards: {Object.values(economy.wildcards).reduce((sum, count) => sum + count, 0)}</span>
            <span>Pack points: {economy.pack_points}</span>
          </div>
        )}
      </section>
    );
  }

  return (
    <section aria-label="Account" data-testid="account-panel" className="rounded-xl border border-slate-800 bg-slate-900/60 p-4">
      <div className="mb-2 flex items-center gap-2 text-sm">
        <button
          type="button"
          onClick={() => setMode("login")}
          className={mode === "login" ? "font-semibold text-amber-300" : "text-slate-400 hover:text-white"}
        >
          Log in
        </button>
        <span className="text-slate-600">/</span>
        <button
          type="button"
          onClick={() => setMode("signup")}
          className={mode === "signup" ? "font-semibold text-amber-300" : "text-slate-400 hover:text-white"}
        >
          Create account
        </button>
      </div>
      <form onSubmit={submit} className="flex flex-wrap items-end gap-2">
        <label className="flex flex-col text-xs text-slate-300">
          Handle
          <input
            value={handle}
            onChange={(event) => setHandle(event.target.value)}
            autoComplete="username"
            className="mt-1 w-40 rounded-md border border-slate-700 bg-slate-950 px-2 py-1.5 text-sm text-white"
          />
        </label>
        <label className="flex flex-col text-xs text-slate-300">
          Password
          <input
            type="password"
            value={password}
            onChange={(event) => setPassword(event.target.value)}
            autoComplete={mode === "signup" ? "new-password" : "current-password"}
            className="mt-1 w-48 rounded-md border border-slate-700 bg-slate-950 px-2 py-1.5 text-sm text-white"
          />
        </label>
        <button
          type="submit"
          disabled={busy || !handle.trim() || !password}
          className="rounded-md bg-amber-400 px-3 py-1.5 text-sm font-semibold text-slate-950 hover:bg-amber-300 disabled:opacity-50"
        >
          {mode === "signup" ? "Sign up" : "Log in"}
        </button>
      </form>
      <p className="mt-2 text-xs text-slate-400">
        Handles are 3–24 characters (letters, digits, underscore). {mode === "signup" ? "New accounts start with 3 packs and starter wildcards." : "No email needed."}
      </p>
      {error && (
        <p role="alert" className="mt-2 text-xs text-red-300">
          {error}
        </p>
      )}
    </section>
  );
}
