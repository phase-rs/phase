import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameEvent, LocalMutationResult } from "../../adapter/types";
import { actionRejectionError } from "../../adapter/types";
import { audioManager } from "../../audio/AudioManager";
import { P2PHostAdapter } from "../../adapter/p2p-adapter";
import { discardTimedOutLocalPublication, getLocalGameBinding, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, processRemoteUpdate } from "../dispatch";

vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

// These prompts answer through the store's own dispatch, which plays no animation.
const cast: GameEvent = { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } };
const land: GameEvent = { type: "LandPlayed", data: { object_id: 1, player_id: 0, from_zone: "Hand" } };
const token = (object_id: number): GameEvent => ({ type: "TokenCreated", data: { object_id, name: "Bear", source_id: 9 } });

const PROMPTS: [string, GameAction, GameEvent[], string][] = [
  // A played shock land whose entry choice reports the play with the answer.
  ["a land play's entry choice", { type: "ChooseReplacement", data: { index: 0 } }, [land], "LandPlayed"],
  ["tokens from a choose-one branch", { type: "ChooseBranch", data: { index: 0 } }, [token(1), token(2)], "TokenCreated"],
  ["a choice clicked on the board", { type: "ChooseTarget", data: { target: { Object: 2 } } }, [token(1)], "TokenCreated"],
  ["cascade", { type: "CascadeChoice", data: { choice: { type: "Cast" } } } as GameAction, [cast], "SpellCast"],
  ["miracle", { type: "CastSpellAsMiracle", data: { object_id: 1, card_id: 1 } } as GameAction, [cast], "SpellCast"],
  ["a free-cast window", { type: "FreeCastWindowChoice", data: { selection: 1 } }, [cast], "SpellCast"],
];

const cues = () => vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});

afterEach(() => {
  abandonPendingDispatches();
  vi.restoreAllMocks();
  useGameStore.getState().reset();
});

/** A seat whose answer settles with the reply, as a network guest's or host's does. */
function seatAnswering(submitAction: EngineAdapter["submitAction"]) {
  useGameStore.setState({ gameMode: "online", gameState: buildGameState(), adapter: buildEngineAdapterMock(buildGameState(), { submitAction }) });
}

/** A game on this device, whose answer publishes the engine's receipt. */
async function localGame(events: GameEvent[]) {
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  const initial = buildGameState({ turn_number: 1 });
  const advanced = buildGameState({ turn_number: 2 });
  const before = mockLocalPosition(initial);
  const after = mockLocalPosition(advanced);
  const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
  const adapter = buildEngineAdapterMock(initial, {
    mutateLocal,
    captureLocalCheckpoint: vi.fn().mockResolvedValue({ kind: "captured", context: after, state: { state: advanced } }),
    resumeLocalGame: vi.fn().mockImplementation(async () => ({
      kind: "installed",
      result: {
        snapshot: await adapter.getSnapshot(),
        presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
        eligible: [], persistence: { kind: "skipped" },
      },
    })),
  });
  useGameStore.setState({ gameMode: "ai" });
  await useGameStore.getState().resumeGame("prompt-sounds", adapter, { state: initial });
  adapter.getState.mockResolvedValue(advanced);
  const receipt: LocalMutationResult = {
    kind: "completed", before, after,
    outcome: { status: "applied", result: { events, log_entries: [] } },
    pair: { kind: "read", snapshot: await adapter.getSnapshot() },
  };
  mutateLocal.mockImplementationOnce(async (_request, admission) => {
    admission.posted();
    admission.settled(receipt);
    return receipt;
  });
}

describe("the sound for the player who answers a prompt", () => {
  it.each(PROMPTS)("plays once for %s in a network game", async (_, action, events, sound) => {
    seatAnswering(vi.fn().mockResolvedValue({ events }));
    const playSfx = cues();

    await useGameStore.getState().dispatch(action);

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual([sound]);
  });

  it.each(PROMPTS)("plays once for %s in a game on this device", async (_, action, events, sound) => {
    await localGame(events);
    const playSfx = cues();

    await useGameStore.getState().dispatch(action);

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual([sound]);
  });

  it.each(PROMPTS)("still sounds for the other seat after %s", async (_, _action, events, sound) => {
    useGameStore.setState({ gameMode: "online" });
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const playSfx = cues();

    const state = buildGameState();
    await processRemoteUpdate(
      { state, legalResult: await buildEngineAdapterMock(state).getLegalActions(), seq: Number.MAX_SAFE_INTEGER - PROMPTS.length },
      events,
    );

    // The animated presenter keeps its own count: two tokens sound twice there, as on main.
    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(events.map(() => sound));
  });

  it("plays nothing for an answer the engine rejects", async () => {
    seatAnswering(vi.fn().mockRejectedValue(actionRejectionError({ code: "invalid_action", message: "no" } as never)));
    const playSfx = cues();

    await useGameStore.getState().dispatch(PROMPTS[0][1]).catch(() => undefined);

    expect(playSfx).not.toHaveBeenCalled();
  });
});

/**
 * Two answers in a game on this device, the first's board still to be read: the
 * engine applied it, but the read that came with it failed and the retry is held.
 */
async function unreadAnswer() {
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  const boards = [1, 2, 3].map((turn_number) => buildGameState({ turn_number }));
  const positions = boards.map((board) => mockLocalPosition(board));
  const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
  const adapter = buildEngineAdapterMock(boards[0], {
    mutateLocal,
    captureLocalCheckpoint: vi.fn().mockResolvedValue({ kind: "captured", context: positions[1], state: { state: boards[1] } }),
    resumeLocalGame: vi.fn().mockImplementation(async () => ({
      kind: "installed",
      result: {
        snapshot: await adapter.getSnapshot(),
        presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
        eligible: [], persistence: { kind: "skipped" },
      },
    })),
  });
  useGameStore.setState({ gameMode: "ai" });
  await useGameStore.getState().resumeGame("prompt-sounds", adapter, { state: boards[0] });

  /** The next answer takes board `from` to the one after it. */
  const answer = async (from: number, events: GameEvent[], read: boolean, beforeReply?: () => Promise<void>) => {
    adapter.getState.mockResolvedValue(boards[from + 1]);
    const receipt: LocalMutationResult = {
      kind: "completed", before: positions[from], after: positions[from + 1],
      outcome: { status: "applied", result: { events, log_entries: [] } },
      pair: read ? { kind: "read", snapshot: await adapter.getSnapshot() } : { kind: "failed", message: "pair unreadable" },
    };
    mutateLocal.mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      admission.settled(receipt);
      await beforeReply?.();
      return receipt;
    });
    await useGameStore.getState().dispatch({ type: "ChooseBranch", data: { index: 0 } });
  };

  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  const read = adapter.getSnapshot.getMockImplementation()!;
  /** Holds the retry's read until `release`. */
  const holdRetry = () => adapter.getSnapshot.mockImplementationOnce(async () => {
    await held;
    return read();
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
  return { answer, holdRetry, release, settle, shown: () => useGameStore.getState().localPosition?.position, positions };
}

describe("the sound follows the answer's own board", () => {
  it("plays once when a failed first read publishes on the retry", async () => {
    const game = await unreadAnswer();
    const playSfx = cues();
    game.holdRetry();

    await game.answer(0, [cast], false);
    await game.settle();
    expect(playSfx).not.toHaveBeenCalled();

    game.release();
    await vi.waitFor(() => expect(game.shown()).toBe(game.positions[1].position));
    await game.settle();
    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["SpellCast"]);
  });

  it("is silent for an answer that a later answer's board published over first", async () => {
    const game = await unreadAnswer();
    const playSfx = cues();
    let reply!: () => void;
    let applied!: () => void;
    const held = new Promise<void>((resolve) => { reply = resolve; });
    const reached = new Promise<void>((resolve) => { applied = resolve; });

    // The engine has applied the first answer, but its reply is still on the way
    // when the second answer's board, which covers it, publishes.
    const first = game.answer(0, [cast], true, () => { applied(); return held; });
    await reached;
    await game.answer(1, [land], true);
    await vi.waitFor(() => expect(game.shown()).toBe(game.positions[2].position));
    reply();
    await first;
    await game.settle();

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["LandPlayed"]);
  });

  it("plays each of two answers in quick succession once", async () => {
    const game = await unreadAnswer();
    const playSfx = cues();

    await game.answer(0, [cast], true);
    await game.answer(1, [land], true);
    await game.settle();

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["SpellCast", "LandPlayed"]);
  });

  it.each([
    ["an undo is under way", () => useGameStore.setState({ pendingUndoId: 1 })],
    ["the engine was lost and its board is being recovered", () => discardTimedOutLocalPublication(getLocalGameBinding()!)],
  ])("is silent when %s before the answer's board shows", async (_, interrupt) => {
    const game = await unreadAnswer();
    const playSfx = cues();
    game.holdRetry();

    await game.answer(0, [cast], false);
    interrupt();
    game.release();
    await game.settle();

    expect(playSfx).not.toHaveBeenCalled();
  });

  it("is silent in a hidden tab", async () => {
    const game = await unreadAnswer();
    const playSfx = cues();
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);

    await game.answer(0, [cast], true);
    await game.settle();

    expect(playSfx).not.toHaveBeenCalled();
  });
});

describe("a native-engine P2P host's own answer", () => {
  it("sounds once, from the board its sidecar publishes", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const state = buildGameState();
    const legal = await buildEngineAdapterMock(state).getLegalActions();
    const host = Object.create(P2PHostAdapter.prototype) as unknown as {
      handleNativeRevision: (revision: number, reports: Map<number, unknown>) => Promise<void>;
      onEvent: P2PHostAdapter["onEvent"];
    };
    // The reply, and the sidecar's own publication of the same revision.
    Object.assign(host, {
      nativeBridge: {}, listeners: [], concedingSeats: new Set(), gameRunState: "running",
      authoritativeRevision: 1, sayingRevisions: new Set(), guestSessions: new Map(), nativeWithheldSeats: new Map(),
      nativeInitialSetupPending: false,
      ownsAuthority: () => true,
      playerNamesForSeats: () => ({}),
      recordNativeSeatOutcome: () => {},
      scheduleSayPhraseExpiry: () => {},
      commitTerminalIfComplete: async () => {},
      broadcastStateUpdate: async () => {},
      runAiLoop: async () => false,
      persistAuthoritativeState: async () => {},
      hostSubmissionResult: () => ({ events: [cast] }),
      getSnapshot: () => buildEngineAdapterMock(state).getSnapshot(),
      applyBrowserAction: async () => {
        await host.handleNativeRevision(2, new Map([[0, {
          kind: "view",
          update: { snapshot: { ...(await buildEngineAdapterMock(state).getSnapshot()) }, events: [cast], logEntries: [] },
        }]]));
        return { result: { events: [cast] }, generation: 0 };
      },
    });
    host.onEvent((event) => {
      if (event.type === "stateChanged") void processRemoteUpdate({ state, legalResult: legal, seq: event.snapshot.seq }, event.events);
    });
    useGameStore.setState({ gameMode: "p2p-host", gameState: state, adapter: host as unknown as EngineAdapter });
    const playSfx = cues();

    await useGameStore.getState().dispatch({ type: "ChooseBranch", data: { index: 0 } });
    await new Promise((resolve) => setTimeout(resolve, 50));

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["SpellCast"]);
  });
});
