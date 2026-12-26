import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameState, InteractionSubmission, SubmitResult } from "../../adapter/types";
import { AdapterError, AdapterErrorCode, nextSnapshotSeq } from "../../adapter/types";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import {
  buildLegalActionsResult,
  buildStackEntry,
  gameStateFactory,
} from "../../test/factories/gameStateFactory";
import { isAutomaticPassHeld } from "../automaticPassHold";
import { abandonPendingDispatches, dispatchAction } from "../dispatch";
import { dispatchPassTurn } from "../passTurnRequest";

// A "Fewer stops" Pass turn over the real dispatch pipeline: the press sends the
// engine's own submission captured at the press, unchanged, and nothing else.
vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
}));

function offer(choice: string): InteractionSubmission {
  return {
    interactionId: "pass-turn.0.1" as InteractionSubmission["interactionId"],
    response: { type: "choose", data: { choiceId: choice } },
  } as InteractionSubmission;
}

const OFFER = offer("pass-turn.0.1.pass-turn");
const LATER = offer("pass-turn.0.2.pass-turn");
const base = gameStateFactory.withPlayers(0, 1).priority(0).onTurn(3).build();
const clicked: GameState = { ...base, derived: { ...base.derived, pass_turn_submission: OFFER } };
const legal = buildLegalActionsResult({ actions: [{ type: "PassPriority" }] });

/** A newer decision than the one pressed on, with the engine's newer offer. */
function newerBoard(change: Partial<GameState>): GameState {
  return { ...clicked, ...change, derived: { ...clicked.derived, ...change.derived, pass_turn_submission: LATER } };
}

/** The engine's refusal of a submission whose decision has moved on. */
const STALE = new AdapterError(AdapterErrorCode.STALE_ACTION, "stale interaction", false);

/**
 * An adapter whose interaction submissions wait for `release` (when held) and
 * then answer, or are refused with `refuse`, recording every submission and
 * action it is sent. Snapshots serve `after()`.
 */
function seed(
  pressed: GameState = clicked,
  { held = false, refuse, after = () => pressed }: { held?: boolean; refuse?: unknown; after?: () => GameState } = {},
) {
  let release!: () => void;
  const gate = held ? new Promise<void>((resolve) => { release = resolve; }) : Promise.resolve();
  const interactions: InteractionSubmission[] = [];
  const actions: GameAction[] = [];
  const adapter = buildEngineAdapterMock(pressed, {
    submitAction: vi.fn(async (action: GameAction) => {
      actions.push(action);
      return { events: [] };
    }) as unknown as EngineAdapter["submitAction"],
    submitInteraction: vi.fn(async (submission: InteractionSubmission): Promise<SubmitResult> => {
      interactions.push(submission);
      await gate;
      if (refuse !== undefined) throw refuse;
      return { events: [] } as unknown as SubmitResult;
    }),
    getSnapshot: vi.fn(async () => ({ state: after(), legalResult: legal, seq: nextSnapshotSeq() })),
  });
  useGameStore.setState({
    adapter, gameId: null, gameMode: "ai", gameState: pressed,
    waitingFor: pressed.waiting_for, legalActions: legal.actions,
    lastCommittedSeq: 0, pendingUndoId: null, aiSeatIds: [],
    stateHistory: [], turnCheckpoints: [], events: [], eventHistory: [], logHistory: [], nextLogSeq: 0,
  });
  return { adapter, interactions, actions, release: () => release?.() };
}

async function flush() {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

const initialMode = usePreferencesStore.getState().priorityPassingMode;
const initialSpeed = usePreferencesStore.getState().animationSpeedMultiplier;

beforeEach(() => {
  abandonPendingDispatches();
  useGameStore.getState().reset();
  useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
  usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows", animationSpeedMultiplier: 0 });
});

afterEach(() => {
  abandonPendingDispatches();
  useGameStore.getState().reset();
  useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
  usePreferencesStore.setState({ priorityPassingMode: initialMode, animationSpeedMultiplier: initialSpeed });
});

describe("dispatchPassTurn on Fewer stops", () => {
  it("sends the engine's own Pass turn submission once, with no mode write and no raw request", async () => {
    const { interactions, actions } = seed();
    await dispatchPassTurn();
    expect(interactions).toEqual([OFFER]);
    expect(actions).toEqual([]);
  });

  it("sends nothing when the engine publishes no Pass turn: no raw-request fallback", async () => {
    const { interactions, actions } = seed(base);
    await dispatchPassTurn();
    expect(interactions).toEqual([]);
    expect(actions).toEqual([]);
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("does not substitute a newer Pass turn for the button's rendered offer", async () => {
    const { interactions, actions } = seed(newerBoard({}));
    await dispatchPassTurn({ bound: true, submission: OFFER });
    expect(interactions).toEqual([]);
    expect(actions).toEqual([]);

    await dispatchPassTurn({ bound: true, submission: LATER });
    expect(interactions).toEqual([LATER]);
  });

  it("echoes the submission captured at the press, not one published later", async () => {
    const { interactions, release } = seed(clicked, { held: true });
    const sent = dispatchPassTurn();
    useGameStore.setState({ gameState: { ...clicked, derived: { ...clicked.derived, pass_turn_submission: LATER } } });
    await flush();
    release();
    await sent;
    expect(interactions).toEqual([OFFER]);
  });

  it("holds the automatic pass from the press until the submission settles", async () => {
    const { release } = seed(clicked, { held: true });
    expect(isAutomaticPassHeld()).toBe(false);
    const sent = dispatchPassTurn();
    await flush();
    expect(isAutomaticPassHeld()).toBe(true);

    release();
    await sent;
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("releases the automatic pass when the press is abandoned before it settles", async () => {
    const { adapter, interactions } = seed();
    vi.mocked(adapter.submitInteraction!).mockImplementation(async (submission) => {
      interactions.push(submission);
      return new Promise<never>(() => {});
    });

    void dispatchPassTurn();
    await vi.waitFor(() => expect(interactions).toEqual([OFFER]));
    expect(isAutomaticPassHeld()).toBe(true);

    abandonPendingDispatches({ cause: "undo" });
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("sends nothing while an undo is taking the pressed board back", async () => {
    const { interactions, actions } = seed();
    useGameStore.setState({ pendingUndoId: 1 });
    await dispatchPassTurn();
    expect(interactions).toEqual([]);
    expect(actions).toEqual([]);
  });

  it("commits nothing when the game session is replaced while the submission is on its way", async () => {
    const { adapter, interactions, release } = seed(clicked, { held: true });
    const sent = dispatchPassTurn();
    await flush();
    expect(interactions).toEqual([OFFER]);

    useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 });
    release();
    await sent;
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
  });

  it("commits and sends nothing more when an undo, restore or new game abandons the press on its way", async () => {
    const { adapter, interactions, actions, release } = seed(clicked, { held: true });
    const sent = dispatchPassTurn();
    await flush();
    expect(interactions).toEqual([OFFER]);

    abandonPendingDispatches({ cause: "undo" });
    release();
    await sent;
    expect(interactions).toEqual([OFFER]);
    expect(actions).toEqual([]);
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
  });

  // The press answers one decision. When the decision on screen moves on
  // before the engine admits it, the press still sends only the submission
  // captured on the old decision; the engine refuses it as stale, and the
  // client neither commits it, rebinds it to the newer offer, nor falls back
  // to a raw request. The press is fire-and-forget, so the refusal resolves it
  // rather than surfacing as an unhandled rejection.
  async function pressAcrossAChange(change: GameState) {
    const seeded = seed(clicked, { held: true, refuse: STALE });
    const sent = dispatchPassTurn();
    await flush();
    useGameStore.setState({ gameState: change, waitingFor: change.waiting_for });
    seeded.release();
    await expect(sent).resolves.toBeUndefined();
    // A stale refusal is benign: nothing is reported.
    expect(useAppNotificationStore.getState().notification).toBeNull();
    return seeded;
  }

  it("does not apply the press when the decision on screen is no longer the one pressed on", async () => {
    const change = newerBoard({ stack: [buildStackEntry({ id: 50 })] });
    const { adapter, interactions, actions } = await pressAcrossAChange(change);
    expect(interactions).toEqual([OFFER]);
    expect(actions).toEqual([]);
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
    expect(useGameStore.getState().gameState).toBe(change);
    expect(isAutomaticPassHeld()).toBe(false);
  });

  // CR 117.3c: a Foretell special action, or a Two-Headed Giant teammate's pass
  // (CR 805.5b), leaves the holder, turn, phase and stack alone; only the
  // engine's window count moves.
  it("does not apply the press when the engine has opened a new window for the same seat", async () => {
    const change = newerBoard({ derived: { priority_window_identity: 7 } });
    const { adapter, interactions, actions } = await pressAcrossAChange(change);
    expect(interactions).toEqual([OFFER]);
    expect(actions).toEqual([]);
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
    expect(useGameStore.getState().gameState?.derived?.priority_window_identity).toBe(7);
  });

  it("does not rebind the press to a new window that an action queued ahead of its admission opens", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    const change = newerBoard({ derived: { priority_window_identity: 3 } });
    const { adapter, interactions, actions } = seed(clicked, { after: () => change });
    vi.mocked(adapter.submitAction).mockImplementation(async (action) => {
      actions.push(action);
      await gate;
      return { events: [] };
    });
    const preference = dispatchAction({ type: "SetPhaseStops", data: { stops: [] } });
    const sent = dispatchPassTurn();
    await flush();
    expect(interactions).toEqual([]);
    release();
    await preference;
    await expect(sent).resolves.toBeUndefined();

    expect(actions.map((action) => action.type)).toEqual(["SetPhaseStops"]);
    expect(interactions).toEqual([]);
    expect(useGameStore.getState().gameState?.derived?.priority_window_identity).toBe(3);
    expect(useAppNotificationStore.getState().notification).toBeNull();
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("sends no plain request when the bound submission is refused", async () => {
    const refused = new Error("refused");
    const { adapter, interactions, actions, release } = seed(clicked, { held: true, refuse: refused });
    const sent = dispatchPassTurn();
    await flush();
    release();
    await expect(sent).resolves.toBeUndefined();

    // A non-stale refusal is reported by the queued dispatch, not swallowed.
    expect(useAppNotificationStore.getState().notification).toMatchObject({ description: "refused" });
    expect(useGameStore.getState().gameState).toBe(clicked);
    expect(interactions).toEqual([OFFER]);
    expect(actions).toEqual([]);
    expect(adapter.getSnapshot).not.toHaveBeenCalled();
    expect(isAutomaticPassHeld()).toBe(false);
  });
});

describe("dispatchPassTurn on every other mode", () => {
  it.each(["Standard", "FullControl", "AutoPass"] as const)("%s sends the unchanged raw request", async (mode) => {
    // Auto-pass lives in the engine; the base mode saved under it must not decide.
    usePreferencesStore.setState({
      priorityPassingMode: mode === "AutoPass" ? "SkipLowUseWindows" : mode,
    });
    const { interactions, actions } = seed(
      mode === "AutoPass" ? { ...clicked, priority_passing_modes: { 0: mode } } : clicked,
    );
    await dispatchPassTurn();
    expect(actions).toEqual([{ type: "SetAutoPass", data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } }]);
    expect(interactions).toEqual([]);
  });
});
