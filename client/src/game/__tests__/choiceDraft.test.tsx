import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, WaitingFor } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { buildGameState, buildPlayers, buildPriorityWaitingFor } from "../../test/factories/gameStateFactory";
import { seedBlockRooms } from "../../test/helpers/gameStoreHelpers";
import {
  applyBlockClick,
  blockEditTargets,
  combatDecisionKey,
  canPickBlocker,
  canToggleBlock,
  canSubmitBlockDraft,
  isLiveBlockOffer,
  replaceBlockGroup,
  toggleBlock,
  useBindBlockOffer,
  useBlockDraft,
  type BlockPrompt,
} from "../choiceDraft";

// The rooms ride in the prompt, so the shared browser adapter must never be asked
// for anything: a query that is withheld or fails (a cold or wedged second
// runtime) cannot reach the draft.
const queryMock = vi.hoisted(() => vi.fn());
vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: queryMock }),
}));

// Three Grizzly Bears attack the local seat's blockers:
//   100 Grizzly Bears     ("can block one creature"):                     capacity 1, rooms [1]
//   101 Foriysian Brigade ("can block an additional creature each combat"): capacity 2, rooms [2, 1]
//   102 Palace Guard      ("can block any number of creatures"):          unlimited,  rooms [3, 2, 1]
//   103 a blocker with a published target list but no capacity row
const ATTACKERS = [200, 201, 202];
const ROOMS = { 100: [1], 101: [2, 1], 102: [3, 2, 1] };

function prompt(overrides: Partial<Extract<WaitingFor, { type: "DeclareBlockers" }>["data"]> = {}): BlockPrompt {
  return {
    type: "DeclareBlockers",
    data: {
      player: 0,
      valid_blocker_ids: [100, 101, 102, 103],
      valid_block_targets: { "100": ATTACKERS, "101": ATTACKERS, "102": ATTACKERS, "103": ATTACKERS },
      block_capacities: { "100": 1, "101": 2, "102": null },
      block_draft_rooms: ROOMS,
      ...overrides,
    },
  };
}

function gameState(waitingFor: WaitingFor): GameState {
  return buildGameState({
    turn_number: 4,
    active_player: 1,
    phase: "DeclareBlockers",
    players: buildPlayers([{ id: 0 }, { id: 1 }]),
    priority_player: 0,
    waiting_for: waitingFor,
  });
}

function setPrompt(next: BlockPrompt) {
  act(() => {
    useGameStore.setState({ gameState: gameState(next), waitingFor: next, pendingUndoId: null });
  });
}

// The engine's own identity for the blocker decision: the viewer's `interactionIds`,
// committed in the same snapshot as the prompt. The opportunity list is empty, the
// shape a large board's projection takes when it overflows its aggregate budget, so
// the identity is proven to travel without it.
function viewAt(interactionId: string) {
  return { canSubmit: true, authorizedSubmitters: [0], opportunities: [], interactionIds: [interactionId] } as never;
}

function held(blocker: number): number[] {
  return [...(useUiStore.getState().blockerAssignments.get(blocker) ?? [])].sort();
}

beforeEach(() => {
  queryMock.mockReset();
  queryMock.mockReturnValue(new Promise(() => {}));
  act(() => {
    useUiStore.setState({
      combatMode: "blockers",
      pendingBlocker: null,
      blockerAssignments: new Map(),
      blockOffer: null,
    });
  });
  act(() => useGameStore.setState({ viewerInteraction: null }));
  setPrompt(prompt());
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("toggling a block against the engine's rooms", () => {
  it("lets Grizzly Bears block one attacker and refuses a second until the first is removed", () => {
    const offer = seedBlockRooms(ROOMS);

    expect(toggleBlock(offer, 100, 200)).toBe(true);
    expect(toggleBlock(offer, 100, 201)).toBe(false);
    expect(held(100)).toEqual([200]);

    expect(toggleBlock(offer, 100, 200)).toBe(true);
    expect(held(100)).toEqual([]);
    expect(useUiStore.getState().blockerAssignments.has(100)).toBe(false);
    expect(toggleBlock(offer, 100, 201)).toBe(true);
    expect(held(100)).toEqual([201]);
  });

  it("lets Foriysian Brigade block two of three and refuses the third", () => {
    const offer = seedBlockRooms(ROOMS);

    expect(toggleBlock(offer, 101, 200)).toBe(true);
    expect(toggleBlock(offer, 101, 202)).toBe(true);
    expect(toggleBlock(offer, 101, 201)).toBe(false);
    expect(held(101)).toEqual([200, 202]);
  });

  it("lets Palace Guard block every offered attacker", () => {
    const offer = seedBlockRooms(ROOMS);

    for (const attacker of ATTACKERS) expect(toggleBlock(offer, 102, attacker)).toBe(true);
    expect(held(102)).toEqual(ATTACKERS);
  });

  it("grants nothing to a blocker with no published capacity row, never an unlimited grant", () => {
    const offer = seedBlockRooms(ROOMS);

    expect(canPickBlocker(offer, new Map(), 103)).toBe(false);
    expect(toggleBlock(offer, 103, 200)).toBe(false);
    expect(held(103)).toEqual([]);
    expect([...blockEditTargets(offer, new Map(), 103)]).toEqual([]);
  });

  it("refuses an attacker the prompt never offered that blocker", () => {
    const offer = seedBlockRooms(ROOMS);

    expect(toggleBlock(offer, 102, 999)).toBe(false);
    expect(held(102)).toEqual([]);
  });

  it("reads the edit targets and picks from the held edges and the remaining rooms", () => {
    const offer = seedBlockRooms(ROOMS);
    const bearHolds = new Map([[100, new Set([200])]]);

    expect(canPickBlocker(offer, new Map(), 100)).toBe(true);
    // Bears is full: only its held edge is still editable (a removal).
    expect([...blockEditTargets(offer, bearHolds, 100)]).toEqual([200]);
    expect(canToggleBlock(offer, bearHolds, 100, 200)).toBe(true);
    expect(canToggleBlock(offer, bearHolds, 100, 201)).toBe(false);
    // Nothing held: every offered attacker is open.
    expect([...blockEditTargets(offer, new Map(), 101)]).toEqual(ATTACKERS);
  });
});

describe("replacing a group of edges atomically", () => {
  it("lets a strict removal through even when the blocker is full", () => {
    const offer = seedBlockRooms(ROOMS);
    toggleBlock(offer, 101, 200);
    toggleBlock(offer, 101, 201);

    expect(replaceBlockGroup(offer, 101, [200, 201], [])).toBe(true);
    expect(held(101)).toEqual([]);
  });

  it("refuses a replacement that would exceed the rooms and leaves the draft untouched", () => {
    const offer = seedBlockRooms(ROOMS);
    toggleBlock(offer, 101, 200);

    // One edge stays outside the group, so only one slot remains for two picks.
    expect(replaceBlockGroup(offer, 101, [201, 202], [201, 202])).toBe(false);
    expect(held(101)).toEqual([200]);
    expect(replaceBlockGroup(offer, 101, [201, 202], [201])).toBe(true);
    expect(held(101)).toEqual([200, 201]);
  });

  it("keeps edges outside the group and refuses a selection outside the group", () => {
    const offer = seedBlockRooms(ROOMS);
    toggleBlock(offer, 102, 202);

    expect(replaceBlockGroup(offer, 102, [200, 201], [200, 202])).toBe(false);
    expect(replaceBlockGroup(offer, 102, [200, 201], [200])).toBe(true);
    expect(held(102)).toEqual([200, 202]);
  });
});

describe("the final submit check", () => {
  const stage = (entries: [number, number[]][]) =>
    new Map(entries.map(([blocker, attackers]) => [blocker, new Set(attackers)]));

  it("passes only a staged set that fits the rooms and was offered", () => {
    const offer = seedBlockRooms(ROOMS);

    expect(canSubmitBlockDraft(offer, stage([[100, [200]], [101, [200, 201]], [102, [200, 201, 202]]]))).toBe(true);
    // Grizzly Bears can block one creature: a writer that bypasses the guarded mutators is stopped here.
    expect(canSubmitBlockDraft(offer, stage([[100, [200, 201]]]))).toBe(false);
    // A blocker with no published capacity row has no room at all.
    expect(canSubmitBlockDraft(offer, stage([[103, [200]]]))).toBe(false);
    // An attacker the engine never offered.
    expect(canSubmitBlockDraft(offer, stage([[102, [999]]]))).toBe(false);
    // A stale offer never submits.
    setPrompt(prompt({ block_capacities: { "100": 1, "101": 1, "102": null } }));
    expect(canSubmitBlockDraft(offer, stage([[100, [200]]]))).toBe(false);
  });

  it("keys an offer without throwing on a partial viewer interaction", () => {
    expect(() => combatDecisionKey(prompt(), 1, { canSubmit: true } as never, 0)).not.toThrow();
  });
});

describe("an offer is only editable while it is live", () => {
  it("refuses edits once the prompt's offered targets or capacities change", () => {
    const offer = seedBlockRooms(ROOMS);
    expect(isLiveBlockOffer(offer)).toBe(true);

    setPrompt(prompt({ block_capacities: { "100": 1, "101": 1, "102": null } }));

    expect(isLiveBlockOffer(offer)).toBe(false);
    expect(toggleBlock(offer, 102, 200)).toBe(false);
  });

  it("refuses edits the moment the engine's interaction id changes, before any rebind", () => {
    // No hook is mounted here, so nothing rebinds the offer: the live check alone must refuse it.
    act(() => useGameStore.setState({ viewerInteraction: viewAt("s.1.1") }));
    const offer = seedBlockRooms(ROOMS);
    expect(isLiveBlockOffer(offer)).toBe(true);
    expect(useUiStore.getState().blockOffer).toBe(offer);

    act(() => useGameStore.setState({ viewerInteraction: viewAt("t.9.1") }));

    expect(useUiStore.getState().blockOffer).toBe(offer);
    expect(isLiveBlockOffer(offer)).toBe(false);
    expect(toggleBlock(offer, 100, 200)).toBe(false);
    expect(canSubmitBlockDraft(offer, new Map())).toBe(false);
  });

  it("refuses edits while an undo is pending", () => {
    const offer = seedBlockRooms(ROOMS);
    act(() => useGameStore.setState({ pendingUndoId: 7 }));

    expect(toggleBlock(offer, 100, 200)).toBe(false);
  });

  it("refuses edits once another seat is the one acting (turn control)", () => {
    const offer = seedBlockRooms(ROOMS);
    // CR 723.5: the engine names seat 1 as the one authorized submitter for
    // seat 0's decisions, so this client (seat 0) cannot act.
    const controlled = gameState(prompt());
    act(() =>
      useGameStore.setState({
        gameState: { ...controlled, derived: { ...controlled.derived, unique_authorized_submitter: 1 } },
      }),
    );

    expect(toggleBlock(offer, 100, 200)).toBe(false);
  });

  it("refuses edits outside blocker mode and with an offer the store no longer holds", () => {
    const offer = seedBlockRooms(ROOMS);
    act(() => useUiStore.setState({ combatMode: "attackers" }));
    expect(toggleBlock(offer, 100, 200)).toBe(false);

    act(() => useUiStore.setState({ combatMode: "blockers", blockOffer: null }));
    expect(toggleBlock(offer, 100, 200)).toBe(false);
  });
});

describe("useBlockDraft", () => {
  it("hands out no offer and no assignments until the live prompt is bound", () => {
    act(() => useUiStore.setState({ blockerAssignments: new Map([[100, new Set([200])]]) }));
    const { result } = renderHook(() => useBlockDraft());

    expect(result.current.offer).toBeNull();
    expect(result.current.assignments.size).toBe(0);
    expect(result.current.canAct).toBe(true);
  });

  it("keeps staged blocks when the same prompt is re-issued by an unrelated state commit", () => {
    const offer = seedBlockRooms(ROOMS);
    toggleBlock(offer, 101, 200);
    const { result } = renderHook(() => useBlockDraft());
    expect(result.current.offer).toBe(offer);

    // A fresh but equal prompt object (every commit replaces `waitingFor`).
    setPrompt(prompt());

    expect(result.current.offer).toBe(offer);
    expect([...(result.current.assignments.get(101) ?? [])]).toEqual([200]);
  });

  it("drops the offer and the staged blocks it guarded when the prompt really changes", () => {
    const offer = seedBlockRooms(ROOMS);
    toggleBlock(offer, 101, 200);
    const { result } = renderHook(() => useBlockDraft());

    setPrompt(prompt({ block_capacities: { "100": 1, "101": 1, "102": null } }));

    expect(result.current.offer).toBeNull();
    expect(result.current.assignments.size).toBe(0);
  });

  it("keys an offer by the session, the acting seat and the rewind as well as the prompt", () => {
    const base = combatDecisionKey(prompt(), 1, null, 0);
    expect(combatDecisionKey(prompt(), 1, null, 0)).toBe(base);
    expect(combatDecisionKey(prompt(), 2, null, 0)).not.toBe(base);
    expect(combatDecisionKey(prompt({ player: 1 }), 1, null, 0)).not.toBe(base);
    expect(combatDecisionKey(prompt(), 1, null, 1)).not.toBe(base);
  });

  it("keys an offer by the engine's interaction id: equal prompts under different ids are different decisions", () => {
    const a = combatDecisionKey(prompt(), 1, viewAt("s.1.1"), 0);
    expect(combatDecisionKey(prompt(), 1, viewAt("s.1.1"), 0)).toBe(a);
    expect(combatDecisionKey(prompt(), 1, viewAt("t.9.1"), 0)).not.toBe(a);
  });

  it("falls back to the rewind count only when the engine published no interaction id", () => {
    // With an id, the late takeback notice (rewind count + 1) is not part of the identity ...
    expect(combatDecisionKey(prompt(), 1, viewAt("s.1.1"), 1)).toBe(combatDecisionKey(prompt(), 1, viewAt("s.1.1"), 0));
    // ... without one, it is the only identity there is.
    const noOpportunities = { canSubmit: true, authorizedSubmitters: [0], opportunities: [] } as never;
    expect(combatDecisionKey(prompt(), 1, noOpportunities, 1)).not.toBe(combatDecisionKey(prompt(), 1, noOpportunities, 0));
  });
});

describe("useBindBlockOffer", () => {
  it("binds on an empty slate: staging left in the store by another path is dropped with the new offer", () => {
    act(() =>
      useUiStore.setState({
        blockOffer: null,
        blockerAssignments: new Map([[101, new Set([200])]]),
        pendingBlocker: 101,
      }),
    );

    renderHook(() => useBindBlockOffer(true));

    expect(useUiStore.getState().blockOffer).not.toBeNull();
    expect(held(101)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("binds the prompt's own rooms at once, without asking any engine", () => {
    renderHook(() => useBindBlockOffer(true));

    const bound = useUiStore.getState().blockOffer;
    expect(bound?.rooms).toEqual(ROOMS);
    expect(queryMock).not.toHaveBeenCalled();
    const { result } = renderHook(() => useBlockDraft());
    expect(result.current.offer).toBe(bound);
  });

  it("stages and completes a block while a second engine's answer is withheld", () => {
    // The prompt arrives from the authority that delivered it (a socket, a P2P
    // host, native); a query to the shared browser runtime would never answer.
    renderHook(() => useBindBlockOffer(true));
    const { result } = renderHook(() => useBlockDraft());

    act(() => {
      applyBlockClick(result.current.offer, 101);
      applyBlockClick(result.current.offer, 200);
      applyBlockClick(result.current.offer, 201);
      applyBlockClick(result.current.offer, 202);
    });

    expect(held(101)).toEqual([200, 201]);
    expect(canSubmitBlockDraft(result.current.offer, useUiStore.getState().blockerAssignments)).toBe(true);
    expect(queryMock).not.toHaveBeenCalled();
  });

  it("keeps the offer and the staged blocks across an equal re-issue of the same decision", () => {
    renderHook(() => useBindBlockOffer(true));
    const bound = useUiStore.getState().blockOffer;
    act(() => {
      applyBlockClick(bound, 101);
      applyBlockClick(bound, 200);
    });

    setPrompt(prompt());

    expect(useUiStore.getState().blockOffer).toBe(bound);
    expect(held(101)).toEqual([200]);
  });

  it("starts a new decision empty: staged blocks never carry into another prompt", () => {
    renderHook(() => useBindBlockOffer(true));
    act(() => {
      applyBlockClick(useUiStore.getState().blockOffer, 101);
      applyBlockClick(useUiStore.getState().blockOffer, 200);
    });

    setPrompt(prompt({ block_capacities: { "100": 1, "101": 1, "102": null }, block_draft_rooms: { 101: [1] } }));

    expect(useUiStore.getState().blockOffer?.rooms).toEqual({ 101: [1] });
    expect(useUiStore.getState().blockerAssignments.size).toBe(0);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("restarts the moment an equal restored decision arrives under a new interaction id, before any takeback notice", () => {
    // One human against an AI: the restored StateUpdate is the first and only thing to arrive; no other
    // prompt came between and the notice that bumps `rewindCount` is withheld.
    act(() => useGameStore.setState({ viewerInteraction: viewAt("s.1.1") }));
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

    const restored = prompt();
    act(() =>
      useGameStore.setState({
        gameState: gameState(restored),
        waitingFor: restored,
        viewerInteraction: viewAt("t.9.1"),
        pendingUndoId: null,
      }),
    );

    expect(useGameStore.getState().rewindCount).toBe(rewindBefore);
    expect(held(101)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(useUiStore.getState().blockOffer).not.toBe(old);
    expect(useUiStore.getState().blockOffer?.key).not.toBe(old?.key);
    // The old offer and its staged edges can no longer be submitted.
    expect(canSubmitBlockDraft(old, staged)).toBe(false);
  });

  it("keeps what is staged on the restored decision when the takeback notice arrives after it", () => {
    act(() => useGameStore.setState({ viewerInteraction: viewAt("s.1.1") }));
    renderHook(() => useBindBlockOffer(true));
    const restored = prompt();
    act(() =>
      useGameStore.setState({
        gameState: gameState(restored),
        waitingFor: restored,
        viewerInteraction: viewAt("t.9.1"),
      }),
    );
    act(() => {
      applyBlockClick(useUiStore.getState().blockOffer, 101);
      applyBlockClick(useUiStore.getState().blockOffer, 200);
    });
    expect(held(101)).toEqual([200]);
    const bound = useUiStore.getState().blockOffer;

    // The approved notice lands after the restored state and bumps the rewind count.
    act(() => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 }));

    expect(useUiStore.getState().blockOffer).toBe(bound);
    expect(held(101)).toEqual([200]);
    expect(useUiStore.getState().pendingBlocker).toBe(101);
  });

  it("keeps the staged blocks and the picked blocker across an equal re-issue under the same interaction id", () => {
    act(() => useGameStore.setState({ viewerInteraction: viewAt("s.1.1") }));
    renderHook(() => useBindBlockOffer(true));
    act(() => {
      applyBlockClick(useUiStore.getState().blockOffer, 101);
      applyBlockClick(useUiStore.getState().blockOffer, 200);
    });
    const bound = useUiStore.getState().blockOffer;

    const equal = prompt();
    act(() =>
      useGameStore.setState({
        gameState: gameState(equal),
        waitingFor: equal,
        viewerInteraction: viewAt("s.1.1"),
      }),
    );

    expect(useUiStore.getState().blockOffer).toBe(bound);
    expect(held(101)).toEqual([200]);
    expect(useUiStore.getState().pendingBlocker).toBe(101);
  });

  it("does not carry a discarded decision's staged blocks through B -> C -> approved rewind to an equal B", () => {
    // Seat 0 is B. While C (another seat) is asked, this client cannot act, so the bind effect is disabled.
    const { rerender } = renderHook(({ enabled }) => useBindBlockOffer(enabled), { initialProps: { enabled: true } });
    act(() => {
      applyBlockClick(useUiStore.getState().blockOffer, 101);
      applyBlockClick(useUiStore.getState().blockOffer, 200);
    });
    expect(held(101)).toEqual([200]);

    // B's declaration is answered and the next defender (seat 1, C) is asked: another seat's prompt.
    rerender({ enabled: false });
    setPrompt(prompt({ player: 1, valid_block_targets: { "300": [201] }, valid_blocker_ids: [300], block_capacities: { "300": 1 }, block_draft_rooms: { 300: [1] } }));

    // Another seat's prompt ends B's decision, even though this seat cannot bind it: nothing of B's is kept.
    expect(useUiStore.getState().blockOffer).toBeNull();
    expect(held(101)).toEqual([]);

    // The takeback is approved. The restored state arrives first, with the old rewind count (a wire order
    // the adapters use), and this seat can act again only once B's prompt is back, as ActionButton does.
    setPrompt(prompt());
    rerender({ enabled: true });
    expect(held(101)).toEqual([]);
    act(() => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 }));

    expect(useUiStore.getState().blockOffer?.rooms).toEqual(ROOMS);
    expect(held(101)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("restarts on an approved rewind even when the restored prompt is equal and no other prompt came between", () => {
    renderHook(() => useBindBlockOffer(true));
    act(() => {
      applyBlockClick(useUiStore.getState().blockOffer, 101);
      applyBlockClick(useUiStore.getState().blockOffer, 200);
    });

    act(() => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 }));
    setPrompt(prompt());

    expect(held(101)).toEqual([]);
  });

  it("binds a prompt with no rooms as no room at all, never an unlimited grant", () => {
    const legacy = prompt();
    delete (legacy.data as { block_draft_rooms?: unknown }).block_draft_rooms;
    setPrompt(legacy);
    renderHook(() => useBindBlockOffer(true));

    const bound = useUiStore.getState().blockOffer;
    expect(bound?.rooms).toEqual({});
    expect(canPickBlocker(bound, new Map(), 102)).toBe(false);
    act(() => {
      applyBlockClick(bound, 102);
      applyBlockClick(bound, 200);
    });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(held(102)).toEqual([]);
  });

  it("the hook alone keeps the staged blocks when the seat momentarily cannot act (the component's own mode change still clears the selection)", () => {
    const { rerender } = renderHook(({ enabled }) => useBindBlockOffer(enabled), {
      initialProps: { enabled: true },
    });
    act(() => useUiStore.setState({ blockerAssignments: new Map([[101, new Set([200])]]) }));

    rerender({ enabled: false });
    expect(useUiStore.getState().blockOffer).not.toBeNull();
    expect(held(101)).toEqual([200]);
    rerender({ enabled: true });
    expect(held(101)).toEqual([200]);
  });

  it("clears the offer when the blocker prompt ends", () => {
    renderHook(() => useBindBlockOffer(true));
    expect(useUiStore.getState().blockOffer).not.toBeNull();

    act(() => {
      useGameStore.setState({
        waitingFor: buildPriorityWaitingFor({ data: { player: 0 } }),
      });
    });

    expect(useUiStore.getState().blockOffer).toBeNull();
  });
});

describe("a click with no live offer", () => {
  it("stages nothing and picks nothing", () => {
    act(() => {
      applyBlockClick(null, 101);
      applyBlockClick(null, 200);
    });

    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(held(101)).toEqual([]);
  });

  it("is refused while an undo is pending, and nothing is replayed once it clears", () => {
    const offer = seedBlockRooms(ROOMS);
    act(() => useGameStore.setState({ pendingUndoId: 7 }));

    act(() => {
      applyBlockClick(offer, 100);
    });
    act(() => useGameStore.setState({ pendingUndoId: null }));

    expect(isLiveBlockOffer(offer)).toBe(true);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(held(100)).toEqual([]);
  });
});
