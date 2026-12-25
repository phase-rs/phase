import { useMemo } from "react";

import type { DraftPlayerView } from "../../adapter/draft-adapter";
import {
  scoreDraftPick,
  type DraftPickScore,
  type DraftScoreCard,
} from "../../services/draftPickScore";
import { draftPickHintsEnabled, useSitePrefsStore } from "../../stores/sitePrefsStore";

type Scorer = (card: DraftScoreCard, picked: readonly DraftScoreCard[]) => DraftPickScore;

export interface DraftPickGuideProps {
  view: Pick<DraftPlayerView, "current_pack" | "pool"> | null;
  /** Ranked drafts ALWAYS suppress suggestions, regardless of preferences. */
  ranked?: boolean;
  forceDisabled?: boolean;
  /** Injectable for tests; production passes the pure heuristic. */
  scorer?: Scorer;
  className?: string;
}

/**
 * R8.3 — the "what should I pick next?" panel shown on the draft pick screen.
 * Suggestions are on by default for new players, can be turned off in
 * Settings, and never render in ranked drafts.
 */
export function DraftPickGuide({
  view,
  ranked = false,
  forceDisabled = false,
  scorer = scoreDraftPick,
  className = "",
}: DraftPickGuideProps) {
  const preference = useSitePrefsStore((state) => state.draftPickHints);
  const enabled = draftPickHintsEnabled(preference, ranked) && !forceDisabled;
  const pack = view?.current_pack ?? null;
  const pool = view?.pool ?? [];

  const suggestions = useMemo<DraftPickScore[] | null>(() => {
    if (!enabled || !pack || pack.length === 0) return null;
    return [...pack]
      .map((card) => scorer(card, pool))
      .sort((a, b) => b.score - a.score);
  }, [enabled, pack, pool, scorer]);

  if (!enabled || !suggestions || suggestions.length === 0) return null;
  const top = suggestions[0];
  const runnerUp = suggestions[1];

  return (
    <aside
      data-testid="draft-pick-guide"
      aria-live="polite"
      className={`rounded-lg border border-cyan-400/30 bg-slate-950/85 px-3 py-2 text-slate-100 shadow-lg backdrop-blur ${className}`}
    >
      <div className="flex flex-wrap items-center gap-2 text-[0.7rem] uppercase tracking-wider text-cyan-300/90">
        <span>Draft pick suggestion</span>
        <span className="rounded bg-cyan-400/15 px-1.5 py-0.5 font-semibold text-cyan-100">{top.grade}</span>
        <span className="tabular-nums">{top.score.toFixed(1)}/10</span>
      </div>
      <div className="mt-0.5 text-sm font-semibold text-white">{top.name}</div>
      <div className="text-xs text-slate-300">{top.reason}</div>
      {runnerUp && (
        <div className="mt-0.5 text-[0.7rem] text-slate-400">
          Backup: {runnerUp.name} ({runnerUp.score.toFixed(1)})
        </div>
      )}
      <div className="mt-1 text-[0.68rem] text-slate-500">
        Advice only — your pick stays yours. Turn off in Settings → Play.
      </div>
    </aside>
  );
}

// Ranked drafts always pass ranked — the guide then never renders and never scores.
