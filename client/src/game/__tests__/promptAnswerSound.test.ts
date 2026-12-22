import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameEvent, LocalMutationResult } from "../../adapter/types";
import { actionRejectionError } from "../../adapter/types";
import { audioManager } from "../../audio/AudioManager";
import { useGameStore } from "../../stores/gameStore";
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

  // A native engine sidecar also hands the reply to the remote-update listener.
  it("leaves the sound to the remote presenter when that gets the reply too", async () => {
    useGameStore.setState({
      gameMode: "online",
      gameState: buildGameState(),
      adapter: buildEngineAdapterMock(buildGameState(), {
        presentsOwnReplies: true,
        submitAction: vi.fn().mockResolvedValue({ events: PROMPTS[0][2] }),
      }),
    });
    const playSfx = cues();

    await useGameStore.getState().dispatch(PROMPTS[0][1]);

    expect(playSfx).not.toHaveBeenCalled();
  });

  it("plays nothing for an answer the engine rejects", async () => {
    seatAnswering(vi.fn().mockRejectedValue(actionRejectionError({ code: "invalid_action", message: "no" } as never)));
    const playSfx = cues();

    await useGameStore.getState().dispatch(PROMPTS[0][1]).catch(() => undefined);

    expect(playSfx).not.toHaveBeenCalled();
  });
});
