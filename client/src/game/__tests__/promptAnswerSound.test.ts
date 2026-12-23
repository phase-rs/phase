import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameEvent, LocalMutationResult } from "../../adapter/types";
import { actionRejectionError } from "../../adapter/types";
import { audioManager } from "../../audio/AudioManager";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction, processRemoteUpdate } from "../dispatch";

vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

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
  it.each(PROMPTS)("sounds each event once for %s in a network game", async (_, action, events, sound) => {
    seatAnswering(vi.fn().mockResolvedValue({ events }));
    const playSfx = cues();

    await dispatchAction(action, 0);

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(events.map(() => sound));
  });

  it.each(PROMPTS)("sounds each event once for %s in a game on this device", async (_, action, events, sound) => {
    await localGame(events);
    const playSfx = cues();

    await dispatchAction(action, 0);

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(events.map(() => sound));
  });

  it.each(PROMPTS)("still sounds for the other seat after %s", async (_, _action, events, sound) => {
    useGameStore.setState({ gameMode: "online" });
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const playSfx = cues();

    const state = buildGameState();
    await processRemoteUpdate(
      { state, legalResult: await buildEngineAdapterMock(state).getLegalActions(), seq: Number.MAX_SAFE_INTEGER - PROMPTS.length },
      [...events],
    );

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(events.map(() => sound));
  });

  it("plays nothing for an answer the engine rejects", async () => {
    seatAnswering(vi.fn().mockRejectedValue(actionRejectionError({ code: "invalid_action", message: "no" } as never)));
    const playSfx = cues();

    await dispatchAction(PROMPTS[0][1], 0).catch(() => undefined);

    expect(playSfx).not.toHaveBeenCalled();
  });
});

/** A game on this device that takes two answers, one after the other. */
async function twoAnswers() {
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
  const answer = async (from: number, events: GameEvent[]) => {
    adapter.getState.mockResolvedValue(boards[from + 1]);
    const receipt: LocalMutationResult = {
      kind: "completed", before: positions[from], after: positions[from + 1],
      outcome: { status: "applied", result: { events, log_entries: [] } },
      pair: { kind: "read", snapshot: await adapter.getSnapshot() },
    };
    mutateLocal.mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      admission.settled(receipt);
      return receipt;
    });
    await dispatchAction({ type: "ChooseBranch", data: { index: 0 } }, 0);
  };

  const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
  return { answer, settle };
}

describe("answers on this device", () => {
  it("plays each of two answers in quick succession once", async () => {
    const game = await twoAnswers();
    const playSfx = cues();

    await game.answer(0, [cast]);
    await game.answer(1, [land]);
    await game.settle();

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["SpellCast", "LandPlayed"]);
  });

  it("is silent in a hidden tab", async () => {
    const game = await twoAnswers();
    const playSfx = cues();
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);

    await game.answer(0, [cast]);
    await game.settle();

    expect(playSfx).not.toHaveBeenCalled();
  });
});
