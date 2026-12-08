import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameEvent, LocalMutationResult } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchActionWithOutcome, isDispatchIdle } from "../dispatch";

vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

// Every route that submits to the local engine shows the batch's rolls and
// completed scry once: the board's own dispatch (`runAction`), and the store's
// `dispatch`, which modals answer through and which never reaches `runAction`.
// Contact Other Plane with four Pixie Guides and a level-one Barbarian Class
// rolls its dice in the batch that answers the replacement-order modal; before
// this, that batch's dice never showed.
const ROLLS: GameEvent[] = [
  { type: "DieRollIgnored", data: { player_id: 0, sides: 20, result: 4 } },
  { type: "DieRolled", data: { player_id: 0, sides: 20, result: 15 } },
  { type: "PlayerPerformedAction", data: { player_id: 0, action: "Scry", scry_top_count: 2, scry_bottom_count: 0 } },
];
const DICE = {
  kind: "die", sides: 20, context: "ability",
  rolls: [{ playerId: 0, value: 4, sides: 20, ignored: true }, { playerId: 0, value: 15, sides: 20 }],
};
const SCRY = { playerId: 0, topCount: 2, bottomCount: 0 };
const ORDER: GameAction = { type: "ChooseReplacement", data: { index: 0 } };

afterEach(() => {
  abandonPendingDispatches();
  vi.restoreAllMocks();
  useUiStore.getState().resetDiceRoll();
  useGameStore.getState().reset();
});

/** An owned local game whose next mutation applies with `ROLLS` and publishes its board. */
async function ownedGameThatRolls(gameId: string) {
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.getState().reset();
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
  await useGameStore.getState().resumeGame(gameId, adapter, { state: initial });
  adapter.getState.mockResolvedValue(advanced);
  const pair = await adapter.getSnapshot();
  const receipt: LocalMutationResult = {
    kind: "completed", before, after,
    outcome: { status: "applied", result: { events: ROLLS, log_entries: [] } },
    pair: { kind: "read", snapshot: pair },
  };
  mutateLocal.mockImplementationOnce(async (_request, admission) => {
    admission.posted();
    admission.settled(receipt);
    return receipt;
  });
  return { after, mutateLocal };
}

function watchPresentation() {
  return {
    dice: vi.spyOn(useUiStore.getState(), "flashDiceRoll"),
    scry: vi.spyOn(useUiStore.getState(), "flashScryOutcome"),
  };
}

describe("an engine batch's rolls and scry show once, whichever route submitted it", () => {
  it("shows them for an answer a modal submits through the store's dispatch", async () => {
    const { after, mutateLocal } = await ownedGameThatRolls("present-modal-route");
    const { dice, scry } = watchPresentation();

    await useGameStore.getState().dispatch(ORDER);

    expect(mutateLocal).toHaveBeenCalledOnce();
    await vi.waitFor(() => expect(useGameStore.getState().localPosition?.position).toBe(after.position));
    expect(dice).toHaveBeenCalledExactlyOnceWith(DICE);
    expect(scry).toHaveBeenCalledExactlyOnceWith(SCRY);
  });

  it("shows them once for the board's dispatch, which the store also delivers", async () => {
    const { after, mutateLocal } = await ownedGameThatRolls("present-run-action-route");
    const { dice, scry } = watchPresentation();

    await expect(dispatchActionWithOutcome(ORDER, 0)).resolves.toEqual({ status: "applied" });
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));

    expect(mutateLocal).toHaveBeenCalledOnce();
    expect(useGameStore.getState().localPosition?.position).toBe(after.position);
    expect(dice).toHaveBeenCalledExactlyOnceWith(DICE);
    expect(scry).toHaveBeenCalledExactlyOnceWith(SCRY);
  });
});
