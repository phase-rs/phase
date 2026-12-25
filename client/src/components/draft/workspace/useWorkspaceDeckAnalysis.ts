import { useCallback, useEffect, useMemo, useState } from "react";

import {
  analyzePickPreview,
  analyzeWorkspaceDeck,
  type DraftCardInstance,
  type DraftPickPreviewAnalysis,
  type DraftPickPreviewRequest,
  type DraftPlayerView,
  type DraftWorkspaceDeckAnalysis,
  type DraftWorkspaceDeckRequest,
  type DraftWorkspaceVirtualCopy,
} from "../../../adapter/draft-adapter";
import type { DraftWorkspaceState } from "./types";

export type WorkspaceDeckAnalysisState =
  | { status: "pending" }
  | { status: "resolved"; analysis: DraftWorkspaceDeckAnalysis }
  | { status: "error" };

export type PickPreviewAnalysisState =
  | { status: "pending" }
  | { status: "resolved"; preview: DraftPickPreviewAnalysis }
  | { status: "error" };

const PENDING_ANALYSIS: WorkspaceDeckAnalysisState = { status: "pending" };
const PENDING_PREVIEW: PickPreviewAnalysisState = { status: "pending" };
const EMPTY_CANDIDATE_CARDS: readonly DraftCardInstance[] = [];
const EMPTY_EFFECT_IDS: readonly string[] = [];

/**
 * Resolves the pack card(s) currently under consideration before committing a pick:
 * hovering/focusing an unselected card previews that card alone for comparison,
 * while hovering/focusing a card already inside the selected set (or clearing
 * hover) preserves the complete multi-card selection (Commander pick-2 / draft effects).
 */
export function resolveCandidatePackCards(
  pack: readonly DraftCardInstance[] | null | undefined,
  hoveredPackCardId: string | null,
  selectedCardId: string | null,
  additionalSelectedIds: readonly string[] = [],
): readonly DraftCardInstance[] {
  if (!pack || pack.length === 0) return EMPTY_CANDIDATE_CARDS;
  const selectedIds = new Set<string>();
  if (selectedCardId !== null) selectedIds.add(selectedCardId);
  for (const id of additionalSelectedIds) selectedIds.add(id);
  const selected = selectedIds.size > 0
    ? pack.filter((card) => selectedIds.has(card.instance_id))
    : EMPTY_CANDIDATE_CARDS;
  if (hoveredPackCardId !== null) {
    if (selectedIds.has(hoveredPackCardId) && selected.length > 0) {
      return selected;
    }
    const hovered = pack.find((card) => card.instance_id === hoveredPackCardId);
    if (hovered !== undefined) return [hovered];
  }
  return selected.length > 0 ? selected : EMPTY_CANDIDATE_CARDS;
}

interface WorkspaceDeckAnalysisReading {
  current: WorkspaceDeckAnalysisState;
  display: WorkspaceDeckAnalysisState;
  /** Ask again -- after a failed card-data load, it refetches the export. */
  retry: () => void;
}

/**
 * The engine's answer for `candidate`, keyed by its serialized content so an
 * equal request keeps its answer. While the next answer is pending, `display`
 * keeps showing the previous one, so a readout does not blink out (or drop
 * focus) on every edit.
 */
function useDeckRequestAnalysis(
  candidate: DraftWorkspaceDeckRequest,
  enabled = true,
): WorkspaceDeckAnalysisReading {
  const [attempt, setAttempt] = useState(0);
  const retry = useCallback(() => setAttempt((value) => value + 1), []);
  const key = useMemo(() => (enabled ? JSON.stringify(candidate) : ""), [candidate, enabled]);
  // Keep the same request while its serialized engine input is unchanged.
  // A retry needs a fresh identity even with the same cards.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const request = useMemo(() => ({ ...candidate }), [key, attempt]);
  const [answer, setAnswer] = useState<{
    request: DraftWorkspaceDeckRequest;
    state: WorkspaceDeckAnalysisState;
  } | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    analyzeWorkspaceDeck(request).then(
      (analysis) => {
        if (!cancelled) setAnswer({ request, state: { status: "resolved", analysis } });
      },
      () => {
        if (!cancelled) setAnswer({ request, state: { status: "error" } });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [enabled, request]);
  const current = answer?.request === request ? answer.state : PENDING_ANALYSIS;
  return { current, display: current.status === "pending" && answer !== null ? answer.state : current, retry };
}

/**
 * The engine's reading of the current workspace's Deck: card types, curve,
 * mana symbols, basic-land identity and Clear's dispositions. Keyed by the
 * Deck request, including its columns and authorized additions. Pool-only
 * edits keep the same answer, so nothing ACTS on a stale classification.
 */
export function useWorkspaceDeckAnalysis(
  view: DraftPlayerView,
  workspace: DraftWorkspaceState,
): WorkspaceDeckAnalysisReading {
  const candidate = useMemo<DraftWorkspaceDeckRequest>(() => {
    // The Deck alone: its statistics and Clear's dispositions both read it.
    const virtualDeck: DraftWorkspaceVirtualCopy[] = workspace.virtualBasics
      .filter((basic) => workspace.placements[basic.instanceId]?.zone === "deck")
      .map((basic) => ({ instance_id: basic.instanceId, name: basic.name, zone: "deck" }));
    return {
      deck_columns: Object.fromEntries(Object.entries(workspace.placements)
        .filter(([, placement]) => placement.zone === "deck")
        .map(([id, placement]) => [id, placement.column])),
      physical_deck: view.pool.filter((card) => workspace.placements[card.instance_id]?.zone === "deck"),
      virtual_deck: virtualDeck,
      authorized_addition_names: [...new Set([
        ...view.addable_cards,
        ...(view.grantable_commander_fillers ?? []).map((grant) => grant.card_name),
      ])],
    };
  }, [view, workspace]);
  return useDeckRequestAnalysis(candidate);
}

/**
 * The same engine reading over every card picked so far, whichever zone holds
 * it: a pick rests in the Pool until the player builds, so the Deck alone would
 * read as empty for most of a draft. Only the answer for exactly these picks:
 * its readers show it beside values that follow the pool at once.
 */
export function usePickedCardsAnalysis(pool: readonly DraftCardInstance[]): WorkspaceDeckAnalysisState {
  const candidate = useMemo<DraftWorkspaceDeckRequest>(() => ({
    physical_deck: [...pool],
    virtual_deck: [],
    authorized_addition_names: [],
  }), [pool]);
  return useDeckRequestAnalysis(candidate).current;
}

/**
 * The engine's projection and signed impact of committing candidate pack card(s)
 * (including any activated draft-effect card IDs that return to the pack) onto
 * the current pool. Disabled (making no engine request) when no candidate is active.
 */
export function usePickedCardsPreviewAnalysis(
  pool: readonly DraftCardInstance[],
  candidateCards: readonly DraftCardInstance[],
  activatedEffectIds: readonly string[] = EMPTY_EFFECT_IDS,
): PickPreviewAnalysisState | null {
  const enabled = candidateCards.length > 0;
  const candidate = useMemo<DraftPickPreviewRequest>(() => ({
    pool: enabled ? [...pool] : [],
    candidate_cards: enabled ? [...candidateCards] : [],
    activated_effect_ids: enabled ? [...activatedEffectIds] : [],
  }), [activatedEffectIds, candidateCards, enabled, pool]);
  const key = useMemo(() => (enabled ? JSON.stringify(candidate) : ""), [candidate, enabled]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const request = useMemo(() => ({ ...candidate }), [key]);
  const [answer, setAnswer] = useState<{
    request: DraftPickPreviewRequest;
    state: PickPreviewAnalysisState;
  } | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    analyzePickPreview(request).then(
      (preview) => {
        if (!cancelled) setAnswer({ request, state: { status: "resolved", preview } });
      },
      () => {
        if (!cancelled) setAnswer({ request, state: { status: "error" } });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [enabled, request]);
  if (!enabled) return null;
  return answer?.request === request ? answer.state : PENDING_PREVIEW;
}
