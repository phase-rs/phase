import { useEffect, useState, type FormEvent } from "react";

import { siteApi, SiteApiError, type SiteUser } from "../../services/siteClient";
import { menuButtonClass } from "../menu/buttonStyles";

export interface AccountPanelProps {
  onAuthChange?: (user: SiteUser | null) => void;
}

/**
 * Optional handle+password account box. Cards and curated loaners are free;
 * accounts only keep a handle, rank and profile between visits.
 */
export function AccountPanel({ onAuthChange }: AccountPanelProps) {
  const [user, setUser] = useState<SiteUser | null>(null);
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
      .then((res) => {
        if (cancelled) return;
        applyUser(res.user);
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
    setBusy(false);
  };

  if (user) {
    return (
      <section
        aria-label="Account"
        data-testid="account-panel"
        className="rounded-[10px] border border-hairline bg-slate-950/48 p-4"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="min-w-0">
            <div className="text-[0.62rem] font-semibold uppercase tracking-[0.16em] text-fg-meta">
              Signed in
            </div>
            <div className="truncate text-sm font-semibold text-fg">@{user.handle}</div>
          </div>
          <button
            type="button"
            onClick={logout}
            disabled={busy}
            className={menuButtonClass({ tone: "neutral", size: "xs" })}
          >
            Log out
          </button>
        </div>
        <p className="mt-2 text-xs leading-5 text-fg-muted">
          Your handle is kept for ranked and leaderboards. Cards stay free.
        </p>
      </section>
    );
  }

  return (
    <section
      aria-label="Account"
      data-testid="account-panel"
      className="rounded-[10px] border border-hairline bg-slate-950/48 p-4"
    >
      <div className="mb-3 flex items-center gap-1 rounded-[8px] border border-hairline bg-black/22 p-1 text-xs">
        <button
          type="button"
          onClick={() => setMode("login")}
          aria-pressed={mode === "login"}
          className={`min-h-8 flex-1 rounded-[6px] px-2 font-medium transition-colors ${
            mode === "login" ? "bg-white/[0.08] text-fg" : "text-fg-muted hover:text-white"
          }`}
        >
          Log in
        </button>
        <button
          type="button"
          onClick={() => setMode("signup")}
          aria-pressed={mode === "signup"}
          className={`min-h-8 flex-1 rounded-[6px] px-2 font-medium transition-colors ${
            mode === "signup" ? "bg-white/[0.08] text-fg" : "text-fg-muted hover:text-white"
          }`}
        >
          Create account
        </button>
      </div>
      <form onSubmit={submit} className="flex min-w-0 flex-col gap-2.5">
        <label className="flex min-w-0 flex-col text-xs text-fg-muted">
          Handle
          <input
            value={handle}
            onChange={(event) => setHandle(event.target.value)}
            autoComplete="username"
            className="mt-1 h-9 w-full min-w-0 rounded-[8px] border border-white/12 bg-slate-950/80 px-2.5 text-sm text-white outline-none transition-colors focus:border-white/25"
          />
        </label>
        <label className="flex min-w-0 flex-col text-xs text-fg-muted">
          Password
          <input
            type="password"
            value={password}
            onChange={(event) => setPassword(event.target.value)}
            autoComplete={mode === "signup" ? "new-password" : "current-password"}
            className="mt-1 h-9 w-full min-w-0 rounded-[8px] border border-white/12 bg-slate-950/80 px-2.5 text-sm text-white outline-none transition-colors focus:border-white/25"
          />
        </label>
        <button
          type="submit"
          disabled={busy || !handle.trim() || !password}
          className="inline-flex min-h-9 items-center justify-center rounded-[8px] border border-amber-300/30 bg-amber-400 px-3 py-1.5 text-sm font-semibold text-slate-950 transition-colors hover:bg-amber-300 disabled:cursor-not-allowed disabled:opacity-50"
        >
          {mode === "signup" ? "Sign up" : "Log in"}
        </button>
      </form>
      <p className="mt-2.5 text-xs leading-5 text-fg-muted">
        Optional. Handles are 3–24 characters (letters, digits, underscore); no email needed.
        Cards and curated loaners are free.
      </p>
      {error && (
        <p role="alert" className="mt-2 text-xs text-red-300">
          {error}
        </p>
      )}
    </section>
  );
}
