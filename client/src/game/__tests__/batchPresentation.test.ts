import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, GameEvent, LocalMutationResult } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState, buildLegalActionsResult } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchActionWithOutcome, dispatchInteraction, isDispatchIdle } from "../dispatch";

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

// A reply that settles the submitting client's own pending action (a P2P
// host's own roll, a WebSocket reply to a pending action) never reaches the
// remote-update listener, so the commit of the non-local `dispatch` shows it.
describe("an engine batch's rolls and scry show once for a game the engine does not own", () => {
  async function remoteGameThatRolls() {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    useGameStore.getState().reset();
    const initial = buildGameState({ turn_number: 1 });
    const adapter = buildEngineAdapterMock(initial);
    await useGameStore.getState().initGame("present-remote-route", adapter);
    useGameStore.setState({ gameMode: "online" });
    adapter.submitAction.mockResolvedValue({ events: [...ROLLS] });
    adapter.getState.mockResolvedValue(buildGameState({ turn_number: 2 }));
    return adapter;
  }

  it("shows them for an answer a modal submits through the store's dispatch", async () => {
    const adapter = await remoteGameThatRolls();
    const { dice, scry } = watchPresentation();

    await useGameStore.getState().dispatch(ORDER);

    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(dice).toHaveBeenCalledExactlyOnceWith(DICE);
    expect(scry).toHaveBeenCalledExactlyOnceWith(SCRY);
  });

  it("shows them for an interaction response", async () => {
    const adapter = await remoteGameThatRolls();
    const submitInteraction = vi.fn<NonNullable<typeof adapter.submitInteraction>>().mockResolvedValue({ events: [...ROLLS] });
    adapter.submitInteraction = submitInteraction;
    const { dice, scry } = watchPresentation();

    await expect(dispatchInteraction({} as never, 0)).resolves.toEqual({ status: "applied" });

    expect(submitInteraction).toHaveBeenCalledOnce();
    expect(dice).toHaveBeenCalledExactlyOnceWith(DICE);
    expect(scry).toHaveBeenCalledExactlyOnceWith(SCRY);
  });

  it("shows nothing for a stale correlated reply, which carries an older board's events", async () => {
    const adapter = await remoteGameThatRolls();
    adapter.submitAction.mockResolvedValue({ events: [...ROLLS], delivery: "advanced", stale: true });
    const { dice, scry } = watchPresentation();

    await useGameStore.getState().dispatch(ORDER);

    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(dice).not.toHaveBeenCalled();
    expect(scry).not.toHaveBeenCalled();
  });

  it("shows a host result an AI follow-up advanced past, which is not stale", async () => {
    const adapter = await remoteGameThatRolls();
    adapter.submitAction.mockResolvedValue({ events: [...ROLLS], delivery: "advanced" });
    const { dice, scry } = watchPresentation();

    await useGameStore.getState().dispatch(ORDER);

    expect(dice).toHaveBeenCalledExactlyOnceWith(DICE);
    expect(scry).toHaveBeenCalledExactlyOnceWith(SCRY);
  });

  it("shows nothing for a stale interaction reply", async () => {
    const adapter = await remoteGameThatRolls();
    adapter.submitInteraction = vi.fn<NonNullable<typeof adapter.submitInteraction>>()
      .mockResolvedValue({ events: [...ROLLS], delivery: "advanced", stale: true });
    const { dice, scry } = watchPresentation();

    await dispatchInteraction({} as never, 0);

    expect(dice).not.toHaveBeenCalled();
    expect(scry).not.toHaveBeenCalled();
  });

  // An interaction is applied iff the store accepted this reply's board, whatever the delivery.
  it.each((["advanced", "advanced-stale", "withheld", "no-op", "none"] as const).flatMap((delivery) =>
    (["new", "cached", "refused"] as const).map((board) => [delivery, board] as const),
  ))("settles an interaction reply delivered %s with a %s board by whether the store accepted it", async (delivery, board) => {
    const adapter = await remoteGameThatRolls();
    if (board === "cached") {
      adapter.getSnapshot = vi.fn(async (): Promise<EngineSnapshot> => {
        const { gameState, lastCommittedSeq } = useGameStore.getState();
        return { state: gameState!, legalResult: buildLegalActionsResult(), seq: lastCommittedSeq };
      });
    } else if (board === "refused") {
      adapter.getSnapshot = vi.fn(async (): Promise<EngineSnapshot> => {
        const older = nextSnapshotSeq();
        useGameStore.getState().commitEngineSnapshot({
          state: buildGameState({ turn_number: 3 }), legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
        });
        return { state: buildGameState({ turn_number: 2 }), legalResult: buildLegalActionsResult(), seq: older };
      });
    }
    const reply = delivery === "advanced-stale" ? { delivery: "advanced" as const, stale: true as const }
      : delivery === "none" ? {} : { delivery };
    adapter.submitInteraction = vi.fn<NonNullable<typeof adapter.submitInteraction>>()
      .mockResolvedValue({ events: [...ROLLS], log_entries: [], ...reply });
    const { dice } = watchPresentation();

    await expect(dispatchInteraction({} as never, 0))
      .resolves.toEqual({ status: board === "refused" ? "stale" : "applied" });

    if (delivery === "advanced" && board === "new") expect(dice).toHaveBeenCalledExactlyOnceWith(DICE);
    if (delivery === "advanced-stale") expect(dice).not.toHaveBeenCalled();
  });

  it("settles a stale board reply without showing its rolls or scry", async () => {
    const adapter = await remoteGameThatRolls();
    adapter.submitAction.mockResolvedValue({ events: [...ROLLS], delivery: "advanced", stale: true });
    const { dice, scry } = watchPresentation();

    await expect(dispatchActionWithOutcome(ORDER, 0)).resolves.toEqual({ status: "superseded", cause: "later-board" });
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));

    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(dice).not.toHaveBeenCalled();
    expect(scry).not.toHaveBeenCalled();
  });

  it("shows a board result an AI follow-up advanced past once, which is not stale", async () => {
    const adapter = await remoteGameThatRolls();
    adapter.submitAction.mockResolvedValue({ events: [...ROLLS], delivery: "advanced" });
    const { dice, scry } = watchPresentation();

    await expect(dispatchActionWithOutcome(ORDER, 0)).resolves.toEqual({ status: "superseded", cause: "later-board" });
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));

    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(dice).toHaveBeenCalledExactlyOnceWith(DICE);
    expect(scry).toHaveBeenCalledExactlyOnceWith(SCRY);
  });

  it("shows them for the board's dispatch", async () => {
    const adapter = await remoteGameThatRolls();
    const { dice, scry } = watchPresentation();

    await expect(dispatchActionWithOutcome(ORDER, 0)).resolves.toEqual({ status: "applied" });
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));

    expect(adapter.submitAction).toHaveBeenCalledOnce();
    expect(dice).toHaveBeenCalledExactlyOnceWith(DICE);
    expect(scry).toHaveBeenCalledExactlyOnceWith(SCRY);
  });
});
