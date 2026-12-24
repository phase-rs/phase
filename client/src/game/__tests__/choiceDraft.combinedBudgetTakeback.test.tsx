import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, ViewerInteraction, WaitingFor } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useUiStore } from "../../stores/uiStore";
import discarded from "../../test-fixtures/combined-budget-blocker-takeback/discarded.json";
import restored from "../../test-fixtures/combined-budget-blocker-takeback/restored.json";
import { buildGameState, buildPlayers } from "../../test/factories/gameStateFactory";
import { applyBlockClick, canSubmitBlockDraft, useBindBlockOffer, type BlockPrompt } from "../choiceDraft";

// A server-approved takeback at a blocker declaration (CR 509.1) on a board whose viewer
// projection overflows the engine's aggregate budget. 87 Warriors attack 107 Warriors
// (Secure the Wastes, twice): the blocker opportunity is valid on its own, but the whole viewer
// payload passes its cap. The engine empties every opportunity and the restored prompt is
// byte-equal to the discarded one. The two fixtures are
// the viewer fragment the engine really published for the discarded decision and for the restored
// one (`crates/engine/tests/integration/block_capacities_blocker_prompt.rs` writes them and compares
// them byte for byte), so nothing here injects an id or an opportunity.
vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: vi.fn(() => new Promise(() => {})) }),
}));

const viewerOf = (fixture: unknown): ViewerInteraction =>
  (fixture as { viewerInteraction: ViewerInteraction }).viewerInteraction;

const ATTACKERS = [200, 201, 202];

// The client-side prompt is a small stand-in for the 87 x 107 one: what matters is that the discarded
// and the restored prompt are equal, which is exactly what the real takeback produces.
function prompt(): BlockPrompt {
  return {
    type: "DeclareBlockers",
    data: {
      player: 1,
      valid_blocker_ids: [100, 101],
      valid_block_targets: { "100": ATTACKERS, "101": ATTACKERS },
      block_capacities: { "100": 1, "101": 2 },
      block_draft_rooms: { 100: [1], 101: [2, 1] },
    },
  };
}

function gameState(waitingFor: WaitingFor): GameState {
  return buildGameState({
    turn_number: 4,
    active_player: 0,
    phase: "DeclareBlockers",
    players: buildPlayers([{ id: 0 }, { id: 1 }]),
    priority_player: 1,
    waiting_for: waitingFor,
  });
}

function held(blocker: number): number[] {
  return [...(useUiStore.getState().blockerAssignments.get(blocker) ?? [])].sort();
}

function install(next: BlockPrompt, viewerInteraction: ViewerInteraction) {
  act(() =>
    useGameStore.setState({
      gameState: gameState(next),
      waitingFor: next,
      viewerInteraction,
      pendingUndoId: null,
    }),
  );
}

beforeEach(() => {
  act(() =>
    useUiStore.setState({
      combatMode: "blockers",
      pendingBlocker: null,
      blockerAssignments: new Map(),
      blockOffer: null,
    }),
  );
  // The blocking seat is seat 1, as in the engine fixtures.
  act(() => {
    useGameStore.setState({ gameMode: "online", viewerInteraction: null });
    useMultiplayerStore.setState({ activePlayerId: 1 });
  });
  install(prompt(), viewerOf(discarded));
});

afterEach(() => {
  cleanup();
  act(() => {
    useGameStore.setState({ gameMode: null, viewerInteraction: null });
    useMultiplayerStore.setState({ activePlayerId: 0 });
  });
});

describe("a takeback where the combined viewer budget empties the opportunity list", () => {
  it("is published by the engine as an empty list, a stated overflow and a changed decision id", () => {
    for (const fixture of [discarded, restored]) {
      expect(viewerOf(fixture).opportunities).toEqual([]);
      expect(viewerOf(fixture).availability).toEqual({ type: "unsupported", data: { reason: "payloadTooLarge" } });
      expect(viewerOf(fixture).interactionIds).toHaveLength(1);
    }
    expect(viewerOf(restored).interactionIds).not.toEqual(viewerOf(discarded).interactionIds);
  });

  it("rejects the old staged draft when the restored snapshot arrives before the takeback notice", () => {
    renderHook(() => useBindBlockOffer(true));
    act(() => {
      applyBlockClick(useUiStore.getState().blockOffer, 101);
      applyBlockClick(useUiStore.getState().blockOffer, 200);
    });
    const old = useUiStore.getState().blockOffer;
    const staged = useUiStore.getState().blockerAssignments;
    expect(held(101)).toEqual([200]);
    expect(canSubmitBlockDraft(old, staged)).toBe(true);
    const rewindBefore = useGameStore.getState().rewindCount;

    // The restored snapshot is the first and only thing that arrives: an equal prompt, no opportunity,
    // the restored decision's own id, and the notice that bumps the rewind count is still withheld.
    install(prompt(), viewerOf(restored));

    expect(useGameStore.getState().rewindCount).toBe(rewindBefore);
    expect(held(101)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(useUiStore.getState().blockOffer).not.toBe(old);
    expect(useUiStore.getState().blockOffer?.key).not.toBe(old?.key);
    expect(canSubmitBlockDraft(old, staged)).toBe(false);
  });

  it("keeps what is staged on the restored decision when the notice arrives after it", () => {
    renderHook(() => useBindBlockOffer(true));
    install(prompt(), viewerOf(restored));
    act(() => {
      applyBlockClick(useUiStore.getState().blockOffer, 101);
      applyBlockClick(useUiStore.getState().blockOffer, 200);
    });
    const bound = useUiStore.getState().blockOffer;
    expect(held(101)).toEqual([200]);

    act(() => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 }));

    expect(useUiStore.getState().blockOffer).toBe(bound);
    expect(held(101)).toEqual([200]);
  });
});
