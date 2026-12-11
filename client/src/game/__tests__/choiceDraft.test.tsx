import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, WaitingFor } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { buildGameState, buildPlayers, buildPriorityWaitingFor } from "../../test/factories/gameStateFactory";
import { seedBlockRooms } from "../../test/helpers/gameStoreHelpers";
import {
  blockEditTargets,
  blockOfferKey,
  canPickBlocker,
  canToggleBlock,
  canSubmitBlockDraft,
  isLiveBlockOffer,
  queueBlockClick,
  resetBlockClickQueue,
  replaceBlockGroup,
  toggleBlock,
  useBlockDraft,
  usePrepareBlockOffer,
  type BlockPrompt,
} from "../choiceDraft";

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

function prompt(overrides: Partial<Extract<WaitingFor, { type: "DeclareBlockers" }>["data"]> = {}): BlockPrompt {
  return {
    type: "DeclareBlockers",
    data: {
      player: 0,
      valid_blocker_ids: [100, 101, 102, 103],
      valid_block_targets: { "100": ATTACKERS, "101": ATTACKERS, "102": ATTACKERS, "103": ATTACKERS },
      block_capacities: { "100": 1, "101": 2, "102": null },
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

/** The live blocker prompt, reactively, as ActionButton passes it. */
const ROOMS = { 100: [1], 101: [2, 1], 102: [3, 2, 1] };

function held(blocker: number): number[] {
  return [...(useUiStore.getState().blockerAssignments.get(blocker) ?? [])].sort();
}

beforeEach(() => {
  queryMock.mockReset();
  resetBlockClickQueue();
  act(() => {
    useUiStore.setState({
      combatMode: "blockers",
      pendingBlocker: null,
      blockerAssignments: new Map(),
      blockOffer: null,
    });
  });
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
    expect(() => blockOfferKey(prompt(), 1, { canSubmit: true } as never)).not.toThrow();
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
  it("hands out no offer and no assignments until the worker has answered", () => {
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

  it("keys an offer by the session and the acting seat as well as the prompt", () => {
    const base = blockOfferKey(prompt(), 1, null);
    expect(blockOfferKey(prompt(), 1, null)).toBe(base);
    expect(blockOfferKey(prompt(), 2, null)).not.toBe(base);
    expect(blockOfferKey(prompt({ player: 1 }), 1, null)).not.toBe(base);
  });
});

describe("usePrepareBlockOffer", () => {
  const answer = {
    100: Uint32Array.of(1),
    101: Uint32Array.of(2, 1),
    102: Uint32Array.of(3, 2, 1),
  };

  it("asks the engine once per offer with the published capacities and offered counts, then binds the rooms", async () => {
    queryMock.mockResolvedValue(answer);
    const live = prompt();
    setPrompt(live);

    renderHook(() => usePrepareBlockOffer(true));
    await act(async () => {});

    expect(queryMock).toHaveBeenCalledTimes(1);
    expect(queryMock).toHaveBeenCalledWith(
      "blockDraftRooms",
      { "100": 1, "101": 2, "102": null },
      { "100": 3, "101": 3, "102": 3, "103": 3 },
    );
    expect(useUiStore.getState().blockOffer?.rooms).toBe(answer);

    // Equal prompt, new object: no second query, offer stays.
    setPrompt(prompt());
    await act(async () => {});
    expect(queryMock).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState().blockOffer?.rooms).toBe(answer);
  });

  it("starts the draft empty and discards an answer the prompt has already moved past", async () => {
    let resolveFirst: (rows: typeof answer) => void = () => {};
    queryMock.mockReturnValueOnce(new Promise((resolve) => { resolveFirst = resolve; }));
    queryMock.mockResolvedValueOnce({ 100: Uint32Array.of(1) });
    act(() => useUiStore.setState({ blockerAssignments: new Map([[101, new Set([200])]]) }));

    renderHook(() => usePrepareBlockOffer(true));
    setPrompt(prompt({ block_capacities: { "100": 1 } }));
    await act(async () => {});
    await act(async () => resolveFirst(answer));

    const bound = useUiStore.getState().blockOffer;
    expect(bound?.rooms).toEqual({ 100: Uint32Array.of(1) });
    expect(bound?.key).toBe(blockOfferKey(useGameStore.getState().waitingFor as BlockPrompt, useGameStore.getState().gameSessionGeneration, null));
    expect(useUiStore.getState().blockerAssignments.size).toBe(0);
  });

  it("retries a rejected query and binds when the worker recovers", async () => {
    vi.useFakeTimers();
    queryMock.mockRejectedValueOnce(new Error("worker not ready")).mockResolvedValueOnce(answer);

    renderHook(() => usePrepareBlockOffer(true));
    await act(async () => {});
    expect(useUiStore.getState().blockOffer).toBeNull();

    await act(async () => { await vi.advanceTimersByTimeAsync(500); });

    expect(queryMock).toHaveBeenCalledTimes(2);
    expect(useUiStore.getState().blockOffer?.rooms).toBe(answer);
  });

  it("keeps retrying past the first few failures while the prompt is live", async () => {
    vi.useFakeTimers();
    queryMock
      .mockRejectedValueOnce(new Error("down"))
      .mockRejectedValueOnce(new Error("down"))
      .mockRejectedValueOnce(new Error("down"))
      .mockRejectedValueOnce(new Error("down"))
      .mockRejectedValueOnce(new Error("down"))
      .mockResolvedValueOnce(answer);

    renderHook(() => usePrepareBlockOffer(true));
    await act(async () => { await vi.advanceTimersByTimeAsync(400 + 1500 + 4000 + 4000 + 100); });
    expect(useUiStore.getState().blockOffer).toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(4000); });

    expect(queryMock).toHaveBeenCalledTimes(6);
    expect(useUiStore.getState().blockOffer?.rooms).toBe(answer);
  });

  it("the hook alone keeps the staged blocks when the seat momentarily cannot act (the component's own mode change still clears the selection)", async () => {
    queryMock.mockResolvedValue(answer);
    const { rerender } = renderHook(({ enabled }) => usePrepareBlockOffer(enabled), {
      initialProps: { enabled: true },
    });
    await act(async () => {});
    act(() => useUiStore.setState({ blockerAssignments: new Map([[101, new Set([200])]]) }));

    rerender({ enabled: false });
    expect(useUiStore.getState().blockOffer).not.toBeNull();
    expect(held(101)).toEqual([200]);
    rerender({ enabled: true });
    expect(held(101)).toEqual([200]);
    expect(queryMock).toHaveBeenCalledTimes(1);
  });

  it("clears the offer when the blocker prompt ends", async () => {
    queryMock.mockResolvedValue(answer);
    renderHook(() => usePrepareBlockOffer(true));
    await act(async () => {});
    expect(useUiStore.getState().blockOffer).not.toBeNull();

    act(() => {
      useGameStore.setState({
        waitingFor: buildPriorityWaitingFor({ data: { player: 0 } }),
      });
    });

    expect(useUiStore.getState().blockOffer).toBeNull();
  });
});

describe("a click before the engine has answered", () => {
  const answer = {
    100: Uint32Array.of(1),
    101: Uint32Array.of(2, 1),
    102: Uint32Array.of(3, 2, 1),
  };

  function deferred<T>() {
    let resolve: (value: T) => void = () => {};
    const promise = new Promise<T>((done) => { resolve = done; });
    return { promise, resolve };
  }

  it("is held and applied in order when the offer binds, not dropped", async () => {
    const reply = deferred<typeof answer>();
    queryMock.mockReturnValueOnce(reply.promise);
    renderHook(() => usePrepareBlockOffer(true));
    await act(async () => {});
    expect(useUiStore.getState().blockOffer).toBeNull();

    // t = 0: Foriysian Brigade, then two attackers, before the worker answers.
    act(() => {
      queueBlockClick(101);
      queueBlockClick(200);
      queueBlockClick(202);
      queueBlockClick(201);
    });
    expect(held(101)).toEqual([]);

    await act(async () => reply.resolve(answer));

    expect(useUiStore.getState().pendingBlocker).toBe(101);
    // Two rooms: the third attacker's click is refused exactly as it would be live.
    expect(held(101)).toEqual([200, 202]);
  });

  it("is dropped when the prompt it was made for has changed before the answer", async () => {
    const first = deferred<typeof answer>();
    queryMock.mockReturnValueOnce(first.promise);
    queryMock.mockResolvedValueOnce({ 101: Uint32Array.of(1) });
    renderHook(() => usePrepareBlockOffer(true));
    await act(async () => {});

    act(() => {
      queueBlockClick(101);
      queueBlockClick(200);
    });
    setPrompt(prompt({ block_capacities: { "100": 1, "101": 1, "102": null } }));
    await act(async () => {});
    await act(async () => first.resolve(answer));

    expect(useUiStore.getState().blockOffer?.rooms).toEqual({ 101: Uint32Array.of(1) });
    expect(held(101)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("is not replayed into a later, equal prompt once its own prompt has ended", async () => {
    const first = deferred<typeof answer>();
    queryMock.mockReturnValueOnce(first.promise);
    queryMock.mockResolvedValueOnce(answer);
    renderHook(() => usePrepareBlockOffer(true));
    await act(async () => {});
    act(() => {
      queueBlockClick(101);
      queueBlockClick(200);
    });

    // The prompt ends before the worker answers (Block with None), then the very same prompt returns (an undo).
    act(() => {
      useGameStore.setState({ waitingFor: buildPriorityWaitingFor({ data: { player: 0 } }) });
    });
    setPrompt(prompt());
    await act(async () => {});
    await act(async () => first.resolve(answer));

    expect(useUiStore.getState().blockOffer?.rooms).toBe(answer);
    expect(held(101)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("is not held once the offer is bound (an undo or another seat's turn suppresses edits on purpose)", async () => {
    const offer = seedBlockRooms(ROOMS);
    act(() => useGameStore.setState({ pendingUndoId: 7 }));

    act(() => {
      queueBlockClick(100);
    });
    act(() => useGameStore.setState({ pendingUndoId: null }));

    expect(isLiveBlockOffer(offer)).toBe(true);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(held(100)).toEqual([]);
  });
});
