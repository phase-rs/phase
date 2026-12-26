import { useState } from "react";

import { siteApi } from "../../services/siteClient";

/** Stable 1-in-5 sample so the prompt is not shown after every game. */
export function shouldAskEnjoyment(seed: string): boolean {
  let hash = 2166136261;
  for (let i = 0; i < seed.length; i += 1) {
    hash ^= seed.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return Math.abs(hash) % 5 === 0;
}

const GAME_TO_SITE_FORMAT: Record<string, string> = {
  standard: "standard",
  pioneer: "pioneer",
  modern: "modern",
  legacy: "legacy",
  vintage: "vintage",
  pauper: "pauper",
  premodern: "premodern",
  historic: "historic",
  timeless: "timeless",
};

export function siteFormatIdFromGameFormatName(name: string | null): string | null {
  if (!name) return null;
  return GAME_TO_SITE_FORMAT[name.trim().toLowerCase()] ?? null;
}

/**
 * Post-match "Would you play this format again?" prompt.
 * Never blocks Rematch: every choice is one click and Skip dismisses it.
 */
export function EnjoymentPrompt({
  formatId,
  matchId,
  result,
  turnCount,
  skip = false,
}: {
  formatId: string | null;
  matchId: string | null;
  result: "win" | "loss" | "draw";
  turnCount: number;
  skip?: boolean;
}) {
  const [answered, setAnswered] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  if (!formatId || !matchId || skip || turnCount < 3) return null;
  if (!shouldAskEnjoyment(`${matchId}:${formatId}`)) return null;

  const answer = async (choice: "yes" | "maybe" | "no") => {
    setError(null);
    setAnswered(choice);
    try {
      await siteApi.postEnjoyment({
        format_id: formatId,
        match_id: matchId,
        result,
        answer: choice,
      });
    } catch {
      setError("Could not send feedback yet — this will not block your rematch.");
    }
  };

  if (answered) {
    return (
      <div
        data-testid="enjoyment-prompt"
        className="mb-3 rounded-lg border border-slate-700 bg-slate-900/80 px-3 py-2 text-xs text-slate-300"
      >
        Thanks — {answered === "yes" ? "glad it was fun." : answered === "maybe" ? "noted." : "noted, we will use that."}
        {error && <span className="ml-2 text-red-300">{error}</span>}
      </div>
    );
  }

  return (
    <div
      data-testid="enjoyment-prompt"
      role="group"
      aria-label="Format enjoyment"
      className="mb-3 rounded-lg border border-amber-400/25 bg-slate-900/85 px-3 py-2 text-xs text-slate-200"
    >
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium">Would you play this format again?</span>
        <button
          type="button"
          onClick={() => void answer("yes")}
          className="rounded border border-emerald-400/40 bg-emerald-400/10 px-2 py-0.5 font-semibold text-emerald-200 hover:bg-emerald-400/20"
        >
          Yes
        </button>
        <button
          type="button"
          onClick={() => void answer("maybe")}
          className="rounded border border-amber-400/40 bg-amber-400/10 px-2 py-0.5 font-semibold text-amber-200 hover:bg-amber-400/20"
        >
          Maybe
        </button>
        <button
          type="button"
          onClick={() => void answer("no")}
          className="rounded border border-slate-600 px-2 py-0.5 text-slate-200 hover:bg-slate-800"
        >
          No
        </button>
        <button
          type="button"
          onClick={() => setAnswered("skip")}
          className="ml-auto rounded px-2 py-0.5 text-slate-400 hover:text-slate-200"
        >
          Skip
        </button>
      </div>
    </div>
  );
}
