import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  AiActionProposal,
  AiProposalSubmission,
  EngineAdapter,
  GameAction,
  GameEvent,
  GameLogEntry,
  GameState,
  InteractionSubmission,
  LocalCheckpoint,
  LocalMutationResult,
  PersistedGameState,
  SubmitResult,
  UndoOutcome,
} from "../../adapter/types";
import { AdapterError, AdapterErrorCode, nextSnapshotSeq } from "../../adapter/types";
import { UndoButton } from "../../components/board/UndoButton";
import { ChoiceModal } from "../../components/modal/ChoiceModal";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { claimLocalInstallation, commitLocalGameSnapshot, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import {
  buildEngineAdapterMock,
  mockLocalPosition,
  mockRestoredState,
  mockTrustedExport,
  setMockUndoWindow,
} from "../../test/factories/engineAdapterFactory";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import {
  abandonPendingDispatches,
  dispatchAction,
  dispatchActionForGameSession,
  dispatchActionWithOutcome,
  dispatchAiActionProposal,
  dispatchInteraction,
  isDispatchIdle,
  undoLastAction,
} from "../dispatch";
import { onEngineLost, onNonFatalPanic, type EngineLostEvent } from "../engineRecovery";

// `debugLog` writes into the game log, the very history under test.
vi.mock("../debugLog", () => ({ debugLog: vi.fn() }));

const HUMAN = 0;
const AI_SEAT = 1;

/** `seat` holds priority on turn 3; the engine's state revision tells the states apart. */
function seatToAct(seat: number, revision: number): GameState {
  const state = gameStateFactory
    .withPlayers(HUMAN, AI_SEAT)
    .onTurn(3)
    .activePlayer(HUMAN)
    .priority(seat)
    .build();
  return { ...state, derived: { ...state.derived, state_revision: revision } };
}

/**
 * The human taps a Forest, then Battlefield Forge, for mana (CR 605.3a):
 * reversible steps, so the engine keeps all three states in one Undo window.
 */
const BEFORE_FIRST_TAP = seatToAct(HUMAN, 1);
const AFTER_FIRST_TAP = seatToAct(HUMAN, 2);
const AFTER_SECOND_TAP = seatToAct(HUMAN, 3);
/** A game a standing preference has changed; a preference closes no window. */
const WITH_NEW_STOPS = seatToAct(HUMAN, 4);
/** CR 117.3d: the human's pass hands the AI seat priority and closes the window. */
const AFTER_PASS = setMockUndoWindow(seatToAct(AI_SEAT, 5), 1);
/** The AI seat's play hands the human priority back, which closes it again. */
const AFTER_AI_PLAY = setMockUndoWindow(seatToAct(HUMAN, 6), 2);
/** The human's pass let Lightning Bolt resolve at the AI seat's 3 life: the human won. */
const GAME_WON = setMockUndoWindow(
  gameStateFactory
    .withPlayers(HUMAN, AI_SEAT)
    .onTurn(3)
    .activePlayer(HUMAN)
    .gameOver(HUMAN)
    .build(),
  1,
);

/** The engine-authored mana activation of the human's land `objectId`. */
function tapFor(objectId: number, mana: "Green" | "Red"): GameAction {
  return {
    type: "TapLandForMana",
    data: { selection: {
      source: { object_id: objectId, incarnation: 1 }, ability_index: null, mana_type: mana,
      output: { type: "Concrete", data: mana }, atomic_combination: null,
      restrictions: [], penalty: "None", taps_for_mana: [],
    } },
  };
}
const FOREST_TAP = tapFor(21, "Green");
/** Battlefield Forge's {R} deals 1 damage to the human: a life change that animates. */
const FORGE_TAP = tapFor(22, "Red");
const PASS: GameAction = { type: "PassPriority" };

function logEntry(text: string): GameLogEntry {
  return {
    seq: 0,
    turn: 3,
    phase: "PreCombatMain",
    category: "Turn",
    segments: [{ type: "Text", value: text }],
    presentation: { importance: "Essential", tone: "Neutral", boundary: "None", visibility: "Public" },
  };
}

const EARLIER_PLAYS = [logEntry("Player 1 casts Sensei's Divining Top"), logEntry("Player 2 casts Sol Ring")];
const EARLIER_LINES = ["Player 1 casts Sensei's Divining Top", "Player 2 casts Sol Ring"];
const FIRST_TAP = logEntry("Player 1 taps Forest for {G}");
const SECOND_TAP = logEntry("Player 1 taps Battlefield Forge for {R}");
const PASSED = logEntry("Player 1 passes priority");
const AI_PLAY = logEntry("Player 2 casts Lightning Bolt");
const AI_PROPOSAL: AiActionProposal = {
  token: "bolt",
  semanticOwner: AI_SEAT,
  actor: AI_SEAT,
  action: { type: "CastSpell", data: { object_id: 40, card_id: 7, targets: [] } },
};
type SetPhaseStops = Extract<GameAction, { type: "SetPhaseStops" }>;

/** An engine-authored prompt's answer, opaque to the client. */
const INTERACTION: InteractionSubmission = {
  interactionId: "interaction-1" as InteractionSubmission["interactionId"],
  response: { type: "number", data: { value: 1 } },
};
/** Normalizes to an animation step, so the action that carries it waits out a real animation. */
const LIFE_LOSS: GameEvent = { type: "LifeChanged", data: { player_id: HUMAN, amount: -1 } };

/** The store's log as text, oldest first. */
function loggedLines(): string[] {
  return useGameStore.getState().logHistory.map((entry) =>
    entry.segments.map((segment) => (segment.type === "Text" ? segment.value : "")).join(""),
  );
}

/**
 * A solo AI game whose engine is a variable that its requests read and change.
 * Like both engine transports, it answers requests one at a time, in the order
 * they were made.
 */
async function startGame(options: { localReceipts?: boolean } = {}) {
  const { localReceipts = false } = options;
  let live: GameState = BEFORE_FIRST_TAP;
  let lastRequest: Promise<unknown> = Promise.resolve();
  function inOrder<Answer>(request: () => Answer | Promise<Answer>): Promise<Answer> {
    const answer = lastRequest.then(request);
    lastRequest = answer.catch(() => undefined);
    return answer;
  }

  /** The engine's Undo window of `state`. */
  const windowOf = (state: GameState) => mockLocalPosition(state).undoWindow;
  /**
   * The engine's `undo_to_checkpoint` admission, which reads the game it would
   * replace: an ended game is kept, and so is one whose Undo window an
   * irreversible action closed after the checkpoint.
   */
  const refusal = (restored: PersistedGameState): UndoOutcome | null => {
    if (live.waiting_for.type === "GameOver") return { status: "gameEnded" };
    return windowOf(mockRestoredState(restored)) === windowOf(live) ? null : { status: "windowClosed" };
  };

  const actionQueue: ((action: GameAction, actor: number) => SubmitResult | Promise<SubmitResult>)[] = [];
  let defaultActionHandler: (action: GameAction, actor: number) => SubmitResult | Promise<SubmitResult> = () => ({
    events: [],
  });
  const proposalQueue: ((proposal: AiActionProposal) => AiProposalSubmission | Promise<AiProposalSubmission>)[] = [];
  let defaultProposalHandler: (proposal: AiActionProposal) => AiProposalSubmission | Promise<AiProposalSubmission> =
    () => ({ status: "stale", reason: "test" });
  const submittedActions: { action: GameAction; actor: number }[] = [];

  const runAction = (action: GameAction, actor: number): SubmitResult | Promise<SubmitResult> => {
    submittedActions.push({ action, actor });
    const next = actionQueue.shift() ?? defaultActionHandler;
    return next(action, actor);
  };
  const runProposal = (proposal: AiActionProposal): AiProposalSubmission | Promise<AiProposalSubmission> => {
    const next = proposalQueue.shift() ?? defaultProposalHandler;
    return next(proposal);
  };

  const isPreferenceAction = (action: GameAction): boolean =>
    action.type === "CancelAutoPass"
    || action.type === "SetPhaseStops"
    || action.type === "SetPriorityPassingMode"
    || action.type === "SetPriorityYield"
    || action.type === "SetMayTriggerAutoChoice"
    || action.type === "SetReplacementAutoChoice"
    || (action.type === "UnAction" && action.data.action.type === "SetEnabled")
    || action.type === "SetTriggerOrderTemplate"
    || action.type === "ReorderHand";

  const mutateLocal = localReceipts
    ? vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>(async (request, admission) => {
        if (!admission.admit()) return { kind: "notApplied", disposition: "stale", before: null };
        admission.posted();
        const receipt = await inOrder(async (): Promise<LocalMutationResult> => {
          const before = mockLocalPosition(live);
          const captureCheckpoint =
            request.captureBefore
            && before.scope !== null
            && !(request.command.kind === "action" && isPreferenceAction(request.command.action));
          const checkpoint = captureCheckpoint && before.scope
            ? {
                state: JSON.parse(mockTrustedExport(live)) as PersistedGameState,
                scope: before.scope,
                undoWindow: before.undoWindow,
              }
            : undefined;
          let outcome: Extract<LocalMutationResult, { kind: "completed" }>["outcome"];
          if (request.command.kind === "action") {
            const result = await runAction(request.command.action, request.command.actor);
            outcome = { status: "applied", result };
          } else if (request.command.kind === "proposal") {
            outcome = await runProposal(request.command.proposal);
          } else {
            throw new Error(`Unsupported local mutation command in test: ${request.command.kind}`);
          }
          const after = mockLocalPosition(live);
          const snapshot = {
            state: live,
            localPosition: after,
            legalResult: await adapter.getLegalActions(),
            seq: nextSnapshotSeq(),
          };
          return {
            kind: "completed",
            before,
            after,
            checkpoint,
            outcome,
            pair: { kind: "read", snapshot },
          };
        });
        admission.settled(receipt);
        return receipt;
      })
    : undefined;

  const adapter = buildEngineAdapterMock(BEFORE_FIRST_TAP, {
    getState: vi.fn(() => inOrder(() => live)),
    exportPersistenceState: vi.fn(() => inOrder(() => mockTrustedExport(live))),
    submitAction: vi.fn((action: GameAction, actor: number) => inOrder(() => runAction(action, actor))),
    submitAiActionProposal: vi.fn((proposal: AiActionProposal) => inOrder(() => runProposal(proposal))),
    ...(mutateLocal ? { mutateLocal } : {}),
    undoToCheckpoint: vi.fn(({ state: restored }: LocalCheckpoint) =>
      inOrder((): UndoOutcome => {
        const refused = refusal(restored);
        if (refused) return refused;
        live = mockRestoredState(restored);
        return { status: "restored" };
      }),
    ),
  });

  /** The engine applies an action that logs `entry` and moves the game to `next`. */
  const applies = (next: GameState, entry: GameLogEntry, events: GameEvent[] = []) => {
    actionQueue.push(() => {
      live = next;
      return { events, log_entries: [entry] };
    });
  };
  /** The engine applies a standing preference, which logs nothing, and moves the game to `next`. */
  const appliesPreference = (next: GameState) => {
    actionQueue.push(() => {
      live = next;
      return { events: [] };
    });
  };
  /** As `applies`, but the engine is still answering until the returned function finishes it. */
  const appliesSlowly = (next: GameState, entry: GameLogEntry) => {
    let finish!: () => void;
    actionQueue.push(() => {
      live = next;
      return new Promise<SubmitResult>((resolve) => {
        finish = () => resolve({ events: [], log_entries: [entry] });
      });
    });
    return () => finish();
  };
  /** The LLM-free AI seat's play, which hands the human priority back. */
  const aiPlays = (events: GameEvent[]) => {
    proposalQueue.push(() => {
      live = AFTER_AI_PLAY;
      return { status: "applied", result: { events, log_entries: [AI_PLAY] } };
    });
  };
  /** The next undo request is still running until the test finishes it, or fails it. */
  const restoresSlowly = () => {
    let settle!: { finish: () => void; fail: (error: Error) => void };
    adapter.undoToCheckpoint.mockImplementationOnce(({ state: restored }: LocalCheckpoint) =>
      inOrder(
        () =>
          new Promise<UndoOutcome>((resolve, reject) => {
            const refused = refusal(restored);
            settle = {
              finish: () => {
                if (refused) return resolve(refused);
                live = mockRestoredState(restored);
                resolve({ status: "restored" });
              },
              fail: reject,
            };
          }),
      ),
    );
    return {
      finish: () => settle.finish(),
      fail: (error: Error) => settle.fail(error),
    };
  };
  /** The next restore fails, leaving the engine as it was. */
  const restoreFails = (error: Error) => {
    adapter.undoToCheckpoint.mockImplementationOnce(() =>
      inOrder(() => {
        throw error;
      }),
    );
  };

  /**
   * The engine answers by what is asked rather than in call order: a passing
   * mode sent by the gameplay preferences sync is held in the live game, the
   * sync's other preferences change nothing scripted, and a tap or a pass moves
   * the game to the next scripted state, as the AI seat's play does. Each keeps
   * the modes, and each state keeps its scripted Undo window.
   */
  const answersByKind = () => {
    const steps: { next: GameState; entry: GameLogEntry; events: GameEvent[] }[] = [];
    const aiPlays: { next: GameState; events: GameEvent[] }[] = [];
    const keepingModes = (next: GameState, modes = live.priority_passing_modes): GameState =>
      setMockUndoWindow({ ...next, priority_passing_modes: modes }, windowOf(next));
    defaultActionHandler = (action: GameAction, actor: number): SubmitResult => {
      if (action.type === "SetPriorityPassingMode") {
        live = keepingModes(live, { ...live.priority_passing_modes, [actor]: action.data.mode });
        return { events: [] };
      }
      if (action.type !== "TapLandForMana" && action.type !== "PassPriority") return { events: [] };
      const step = steps.shift()!;
      live = keepingModes(step.next);
      return { events: step.events, log_entries: [step.entry] };
    };
    defaultProposalHandler = () => {
      const play = aiPlays.shift()!;
      live = keepingModes(play.next);
      return { status: "applied" as const, result: { events: play.events, log_entries: [AI_PLAY] } };
    };
    return {
      step: (next: GameState, entry: GameLogEntry, events: GameEvent[] = []) => {
        steps.push({ next, entry, events });
      },
      aiPlay: (next: GameState, events: GameEvent[]) => {
        aiPlays.push({ next, events });
      },
      /** The passing mode the engine holds for `seat` now. */
      passingMode: (seat: number) => live.priority_passing_modes?.[seat],
      /** The engine's state revision, which tells the scripted states apart. */
      revision: () => live.derived?.state_revision,
    };
  };

  useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [AI_SEAT] });
  // The game so far, committed the way every action's log lines are.
  if (localReceipts) {
    claimLocalInstallation(adapter);
    commitLocalGameSnapshot(adapter, await adapter.getSnapshot(), {
      logEntries: EARLIER_PLAYS,
    });
  } else {
    useGameStore.getState().commitEngineSnapshot(await adapter.getSnapshot(), {
      logEntries: EARLIER_PLAYS,
    });
  }
  return {
    adapter,
    submittedActions,
    applies,
    appliesPreference,
    appliesSlowly,
    aiPlays,
    restoresSlowly,
    restoreFails,
    answersByKind,
  };
}

function KeyboardHarness() {
  useKeyboardShortcuts();
  return null;
}

/** The gameplay preferences sync `GameProvider` mounts. */
function PreferencesSyncHarness() {
  useGameplayPreferencesSync();
  return null;
}

function pressZ(): void {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "z" }));
  });
}

describe("work in flight when Undo is pressed", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    // A real animation window, which is where an in-flight play waits.
    usePreferencesStore.setState({ animationSpeedMultiplier: 1, confirmActivations: false });
    useAppNotificationStore.getState().clearNotification();
    abandonPendingDispatches();
    useGameStore.getState().reset();
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    vi.restoreAllMocks();
    usePreferencesStore.setState({ confirmActivations: false });
    vi.useRealTimers();
  });

  it("adds no log lines or checkpoint for a tap still animating when Undo is clicked", async () => {
    const { adapter, applies } = await startGame({ localReceipts: true });

    // The first tap is checkpointed and commits at once: it plays no animation.
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);

    // The second tap reaches the engine and waits out its damage animation. Its
    // applied local receipt holds the pre-second-tap checkpoint before commit.
    applies(AFTER_SECOND_TAP, SECOND_TAP, [LIFE_LOSS]);
    const secondTap = dispatchAction(FORGE_TAP, HUMAN);
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);

    // Undo steps back only the animating second tap; the first tap survives.
    render(<UndoButton />);
    fireEvent.click(screen.getByRole("button", { name: /undo/i }));
    await vi.advanceTimersByTimeAsync(0);
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    expect(useGameStore.getState().gameState).toEqual(AFTER_FIRST_TAP);

    // The second tap's animation ends after the undo, adding neither log nor checkpoint.
    await vi.runAllTimersAsync();
    await secondTap;

    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}"]);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(useGameStore.getState().gameState).toEqual(AFTER_FIRST_TAP);
  });

  it("tells an outcome caller its tap was taken back, at the undo and not when the animation ends", async () => {
    const { adapter, submittedActions, applies } = await startGame({ localReceipts: true });
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);

    applies(AFTER_SECOND_TAP, SECOND_TAP, [LIFE_LOSS]);
    const settled: string[] = [];
    const inFlight = dispatchActionWithOutcome(FORGE_TAP, HUMAN)
      .then((outcome) => { settled.push("in-flight"); return outcome; });
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);
    const queued = dispatchActionWithOutcome({ type: "SetPhaseStops", data: { stops: [] } }, HUMAN)
      .then((outcome) => { settled.push("queued"); return outcome; });

    await undoLastAction();
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    // Both callers know before the animation window ends; the queued one first.
    await expect(queued).resolves.toEqual({ status: "superseded", cause: "undo" });
    await expect(inFlight).resolves.toEqual({ status: "superseded", cause: "undo" });
    expect(settled).toEqual(["queued", "in-flight"]);

    await vi.runAllTimersAsync();
    expect(settled).toEqual(["queued", "in-flight"]);
    expect(submittedActions).toHaveLength(2);
    expect(useGameStore.getState().gameState).toEqual(AFTER_FIRST_TAP);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
  });

  it("leaves an AI play to commit when Z is pressed after the pass that closed the window", async () => {
    const { adapter, applies, aiPlays } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    // CR 117.3d: the pass hands the decision on, which closes the Undo window.
    applies(AFTER_PASS, PASSED);
    await dispatchAction(PASS, HUMAN);
    expect(useGameStore.getState().stateHistory).toEqual([]);

    aiPlays([LIFE_LOSS]);
    const play = dispatchAiActionProposal(AI_PROPOSAL);
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);

    render(<KeyboardHarness />);
    pressZ();
    await vi.advanceTimersByTimeAsync(0);
    expect(adapter.undoToCheckpoint).not.toHaveBeenCalled();

    await vi.runAllTimersAsync();
    await play;
    expect(loggedLines()).toEqual([
      ...EARLIER_LINES,
      "Player 1 taps Forest for {G}",
      "Player 1 passes priority",
      "Player 2 casts Lightning Bolt",
    ]);
    expect(useGameStore.getState().gameState).toEqual(AFTER_AI_PLAY);
  });

  it("refuses an Undo across an AI play still animating, and lets the play commit", async () => {
    const { adapter, applies, aiPlays } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);

    // The AI seat's play has closed the engine's window, but its board is not
    // presented yet: the first tap's checkpoint still looks current.
    aiPlays([LIFE_LOSS]);
    const play = dispatchAiActionProposal(AI_PROPOSAL);
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);

    render(<KeyboardHarness />);
    pressZ();
    await vi.advanceTimersByTimeAsync(0);
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    await expect(adapter.undoToCheckpoint.mock.results[0].value).resolves.toEqual({ status: "windowClosed" });
    expect(useGameStore.getState().stateHistory).toEqual([]);

    await vi.runAllTimersAsync();
    await play;
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}", "Player 2 casts Lightning Bolt"]);
    expect(useGameStore.getState().gameState).toEqual(AFTER_AI_PLAY);
  });

  it("takes back a store dispatch the engine is still answering when Z is pressed", async () => {
    const { adapter, applies, appliesSlowly } = await startGame();

    // The store's own dispatch (the Pass button, mana payment, most modals)
    // checkpoints the first tap.
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await useGameStore.getState().dispatch(FOREST_TAP);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);

    // The engine is still answering the second tap when Z is pressed.
    const finishSecondTap = appliesSlowly(AFTER_SECOND_TAP, SECOND_TAP);
    const secondTap = useGameStore.getState().dispatch(FORGE_TAP);
    await vi.advanceTimersByTimeAsync(0);

    render(<KeyboardHarness />);
    pressZ();
    await vi.advanceTimersByTimeAsync(0);
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();

    // The engine answers in call order: the second tap, then the restore. So
    // the tap commits before the undo does, and the undo's commit takes its
    // log lines and its checkpoint back with the rest of the undone timeline.
    finishSecondTap();
    await secondTap;
    await vi.advanceTimersByTimeAsync(0);

    expect(loggedLines()).toEqual(EARLIER_LINES);
    expect(useGameStore.getState().stateHistory).toEqual([]);
    expect(useGameStore.getState().gameState).toEqual(BEFORE_FIRST_TAP);
  });

  it.each([false, true])("Z from the focused chooser undoes its board (confirmation setting %s)", async (confirmActivations) => {
    const { applies } = await startGame();
    usePreferencesStore.setState({ confirmActivations });
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);

    // The chooser is open on an object of the board about to be replaced.
    act(() => useUiStore.setState({
      pendingAbilityChoice: { objectId: 77, actions: [] },
    }));

    render(
      <>
        <KeyboardHarness />
        <ChoiceModal
          title="Test activation"
          options={[{ id: "0", label: "Test ability" }]}
          onChoose={vi.fn()}
          autoFocusFirstOption
          trapFocus
        />
      </>,
    );
    const option = screen.getByRole("button", { name: "Test ability" });
    expect(option).toHaveFocus();
    fireEvent.keyDown(option, { key: "z", code: "KeyZ" });
    await vi.advanceTimersByTimeAsync(0);

    expect(useGameStore.getState().gameState).toEqual(BEFORE_FIRST_TAP);
  });

  it("leaves a play in flight to commit when there is nothing to undo", async () => {
    const { applies } = await startGame();
    expect(useGameStore.getState().stateHistory).toEqual([]);

    applies(AFTER_FIRST_TAP, FIRST_TAP, [LIFE_LOSS]);
    const tap = dispatchAction(FOREST_TAP, HUMAN);
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);

    // A press with an empty ring, such as a second click landing after the
    // first undo emptied it, must not abandon the tap.
    await undoLastAction();

    await vi.runAllTimersAsync();
    await tap;
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}"]);
    expect(useGameStore.getState().gameState).toEqual(AFTER_FIRST_TAP);
  });

  it("keeps the game a play still animating has ended when Undo is clicked", async () => {
    const { adapter, applies } = await startGame();

    // The tap is checkpointed and commits at once.
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);

    // The pass ends the game in the engine. Its damage is still animating, so
    // the store presents the board before it, and the Undo button is there to
    // press.
    applies(GAME_WON, PASSED, [LIFE_LOSS]);
    const lethalPass = dispatchAction(PASS, HUMAN);
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);
    expect(useGameStore.getState().waitingFor?.type).toBe("Priority");

    render(<UndoButton />);
    fireEvent.click(screen.getByRole("button", { name: /undo/i }));
    await vi.advanceTimersByTimeAsync(0);
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();

    // The engine kept the ended game, so the pass that ended it commits as
    // usual: the result and its log line stand, and the window it closed
    // leaves no step to take back.
    await vi.runAllTimersAsync();
    await lethalPass;
    expect(useGameStore.getState().gameState).toEqual(GAME_WON);
    expect(loggedLines()).toEqual([
      ...EARLIER_LINES,
      "Player 1 taps Forest for {G}",
      "Player 1 passes priority",
    ]);
    expect(useGameStore.getState().stateHistory).toHaveLength(0);
    expect(useGameStore.getState().pendingUndoId).toBeNull();
  });

  it("still rewinds a game in progress through the same request", async () => {
    const { adapter, applies } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);

    await undoLastAction();

    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    expect(useGameStore.getState().gameState).toEqual(BEFORE_FIRST_TAP);
    expect(loggedLines()).toEqual(EARLIER_LINES);
    expect(useGameStore.getState().stateHistory).toEqual([]);
  });

  it("refuses a pass queued before Undo whose turn comes while the undo restores", async () => {
    const { adapter, submittedActions, applies, restoresSlowly } = await startGame({ localReceipts: true });
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);

    // The second tap's damage animates, and the human's pass queues behind it.
    applies(AFTER_SECOND_TAP, SECOND_TAP, [LIFE_LOSS]);
    const secondTap = dispatchAction(FORGE_TAP, HUMAN);
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);
    applies(AFTER_PASS, PASSED);
    const queuedPass = dispatchAction(PASS, HUMAN);

    // Undo is pressed, and the tap's animation ends while the engine is still
    // restoring, so the queue drains behind the undo's request.
    const restore = restoresSlowly();
    const undoing = undoLastAction();
    await vi.runAllTimersAsync();
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    restore.finish();
    await undoing;
    await secondTap;
    await queuedPass;

    // The pass never reached the engine, and one Undo restored only the second tap.
    expect(submittedActions.map(({ action }) => action.type)).toEqual(["TapLandForMana", "TapLandForMana"]);
    expect(useGameStore.getState().gameState).toEqual(AFTER_FIRST_TAP);
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}"]);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
  });

  it("refuses a pass made while the undo restores, even when the read after the restore fails", async () => {
    const { adapter, applies, restoresSlowly } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);

    const restore = restoresSlowly();
    const undoing = undoLastAction();
    await vi.advanceTimersByTimeAsync(0);
    const submitsBefore = adapter.submitAction.mock.calls.length;

    // The player passes while the restore runs, on the board being undone.
    // Were it let through, the engine would apply it to the restored game, and
    // the re-sync after the failed read below would show it with no line in
    // the log.
    applies(AFTER_PASS, PASSED);
    const refusedPass = dispatchAction(PASS, HUMAN);
    expect(adapter.submitAction).toHaveBeenCalledTimes(submitsBefore);

    const read = adapter.getSnapshot.getMockImplementation()!;
    adapter.getSnapshot.mockImplementationOnce(async () => {
      await read();
      throw new Error("snapshot failed");
    });
    restore.finish();
    await undoing;
    await refusedPass;
    expect(adapter.submitAction).toHaveBeenCalledTimes(submitsBefore);

    // The board, the log and the ring agree on the restored game.
    expect(useGameStore.getState().gameState).toEqual(BEFORE_FIRST_TAP);
    expect(loggedLines()).toEqual(EARLIER_LINES);
    expect(useGameStore.getState().stateHistory).toEqual([]);

    // Reach guard: once the undo is over, the same pass goes through.
    await dispatchAction(PASS, HUMAN);
    expect(adapter.submitAction).toHaveBeenCalledTimes(submitsBefore + 1);
    expect(useGameStore.getState().gameState).toEqual(AFTER_PASS);
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 passes priority"]);
  });

  it("refuses a store dispatch and an interaction made while the undo restores", async () => {
    const { adapter, applies, restoresSlowly } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    const submitInteraction = vi.fn(async (): Promise<SubmitResult> => ({ events: [] }));
    adapter.submitInteraction = submitInteraction;

    const restore = restoresSlowly();
    const undoing = undoLastAction();
    await vi.advanceTimersByTimeAsync(0);
    const submitsBefore = adapter.submitAction.mock.calls.length;

    // The Pass button, mana payment and most modals submit through the
    // store's own dispatch; engine-authored prompts answer as interactions.
    const refusedDispatch = useGameStore.getState().dispatch(FORGE_TAP);
    const refusedInteraction = dispatchInteraction(INTERACTION, HUMAN);
    expect(adapter.submitAction).toHaveBeenCalledTimes(submitsBefore);
    expect(submitInteraction).not.toHaveBeenCalled();

    restore.finish();
    await undoing;
    await expect(refusedDispatch).resolves.toEqual([]);
    await expect(refusedInteraction).resolves.toEqual({ status: "stale" });
    expect(adapter.submitAction).toHaveBeenCalledTimes(submitsBefore);
    expect(submitInteraction).not.toHaveBeenCalled();
    expect(useGameStore.getState().gameState).toEqual(BEFORE_FIRST_TAP);

    // Reach guard: once the undo is over, both go through.
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await useGameStore.getState().dispatch(FOREST_TAP);
    await dispatchInteraction(INTERACTION, HUMAN);
    expect(adapter.submitAction).toHaveBeenCalledTimes(submitsBefore + 1);
    expect(submitInteraction).toHaveBeenCalledOnce();
  });

  it("lets a standing preference through while the undo restores, onto the restored game", async () => {
    const { adapter, applies, appliesPreference, restoresSlowly } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);

    const restore = restoresSlowly();
    const undoing = undoLastAction();
    await vi.advanceTimersByTimeAsync(0);

    // The gameplay preferences sync sends a standing preference whenever it
    // changes, the undo's own commit included, and records it as sent once
    // the send resolves. It is not chosen on the board being undone, so it
    // goes through, and the engine answers it after the restore.
    appliesPreference(WITH_NEW_STOPS);
    const stops: SetPhaseStops["data"]["stops"] = [];
    const preference: SetPhaseStops = { type: "SetPhaseStops", data: { stops } };
    const sent = dispatchActionForGameSession(
      preference,
      adapter,
      useGameStore.getState().gameSessionGeneration,
      HUMAN,
    );
    expect(adapter.submitAction).toHaveBeenLastCalledWith(preference, HUMAN);

    restore.finish();
    await undoing;
    await sent;
    // Answered after the restore, the preference stays in the engine: the
    // board read after both is the restored game with the new preference.
    // Answered before it, the restore would have wiped it.
    expect(useGameStore.getState().gameState).toEqual(WITH_NEW_STOPS);
    expect(useGameStore.getState().stateHistory).toEqual([]);
  });

  it("ignores a second Undo pressed while the first is restoring", async () => {
    const { adapter, applies, restoresSlowly } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    applies(AFTER_SECOND_TAP, SECOND_TAP);
    await dispatchAction(FORGE_TAP, HUMAN);
    expect(useGameStore.getState().stateHistory).toHaveLength(2);

    const restore = restoresSlowly();
    const firstUndo = undoLastAction();
    await vi.advanceTimersByTimeAsync(0);
    await undoLastAction();
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();

    restore.finish();
    await firstUndo;
    expect(useGameStore.getState().gameState).toEqual(AFTER_FIRST_TAP);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(useGameStore.getState().pendingUndoId).toBeNull();
  });

  it("commits nothing when the game is torn down while the undo restores", async () => {
    const { applies, restoresSlowly } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);

    const restore = restoresSlowly();
    const undoing = undoLastAction();
    await vi.advanceTimersByTimeAsync(0);
    // The player leaves the game mid-undo.
    useGameStore.getState().reset();

    restore.finish();
    await undoing;
    expect(useGameStore.getState().gameState).toBeNull();
    expect(useGameStore.getState().logHistory).toEqual([]);
    expect(useGameStore.getState().pendingUndoId).toBeNull();
  });

  it("reports nothing when the game torn down mid-undo fails the restore", async () => {
    const { adapter, applies, restoresSlowly } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);

    const restore = restoresSlowly();
    const undoing = undoLastAction();
    await vi.advanceTimersByTimeAsync(0);
    // Leaving the game disposes the engine, which fails the restore it held.
    useGameStore.getState().reset();
    const readsBefore = adapter.getSnapshot.mock.calls.length;

    restore.fail(new Error("Worker disposed"));
    await undoing;
    expect(useAppNotificationStore.getState().notification).toBeNull();
    expect(adapter.getSnapshot).toHaveBeenCalledTimes(readsBefore);
    expect(useGameStore.getState().gameState).toBeNull();
  });

  it("sends a passing mode queued behind an animation onto the game the undo restored, and drops a queued pass", async () => {
    const { adapter, submittedActions, answersByKind, restoresSlowly } = await startGame({ localReceipts: true });
    const engine = answersByKind();
    usePreferencesStore.setState({ phaseStops: [], priorityPassingMode: "Standard", unCardActionsEnabled: false });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    render(<PreferencesSyncHarness />);
    await vi.advanceTimersByTimeAsync(0);
    // Reach guard: the sync has sent the standing mode.
    expect(engine.passingMode(HUMAN)).toBe("Standard");

    const ringBefore = useGameStore.getState().stateHistory.length;
    engine.step(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    // The tap is a reversible step: its checkpoint is the ring's newest.
    expect(useGameStore.getState().stateHistory).toHaveLength(ringBefore + 1);

    // The second tap's damage animates. The human's pass queues behind it.
    engine.step(AFTER_SECOND_TAP, SECOND_TAP, [LIFE_LOSS]);
    const secondTap = dispatchAction(FORGE_TAP, HUMAN);
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);
    engine.step(AFTER_PASS, PASSED);
    const queuedPass = dispatchAction(PASS, HUMAN);

    // Undo is pressed, and Full Control is turned on before the engine answers:
    // the sync holds its send until the restore commits.
    const restore = restoresSlowly();
    const undoing = undoLastAction();
    act(() => usePreferencesStore.setState({ priorityPassingMode: "FullControl" }));
    await vi.advanceTimersByTimeAsync(0);
    expect(adapter.undoToCheckpoint, "the restore has started").toHaveBeenCalledOnce();
    expect(
      submittedActions.filter(
        ({ action }) => action.type === "SetPriorityPassingMode" && action.data.mode === "FullControl",
      ),
    ).toHaveLength(0);

    // The engine restores while the tap is still animating.
    restore.finish();
    await undoing;
    await vi.runAllTimersAsync();
    await secondTap;
    await queuedPass;

    // One Undo restored only the latest applied reversible step (the second tap):
    // the first tap survives, Full Control reached the restored game, and the
    // queued pass never reached the engine.
    expect(engine.revision()).toBe(AFTER_FIRST_TAP.derived?.state_revision);
    expect(engine.passingMode(HUMAN)).toBe("FullControl");
    expect(
      submittedActions.filter(({ action }) => action.type === "PassPriority"),
    ).toHaveLength(0);
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}"]);
    expect(useGameStore.getState().stateHistory).toHaveLength(ringBefore + 1);
  });

  it.each(["answers", "fails"] as const)(
    "leaves the replacement game's transition, queue and rewind count alone when a torn-down game's undo %s",
    async (settles) => {
      const firstGame = await startGame();
      firstGame.applies(AFTER_FIRST_TAP, FIRST_TAP);
      await dispatchAction(FOREST_TAP, HUMAN);
      const firstRestore = firstGame.restoresSlowly();
      const firstUndo = undoLastAction();
      await vi.advanceTimersByTimeAsync(0);

      // The player leaves and starts another game, where the AI seat's play
      // animates with the human's pass queued behind it.
      useGameStore.getState().reset();
      const secondGame = await startGame();
      secondGame.aiPlays([LIFE_LOSS]);
      const transition = dispatchAiActionProposal(AI_PROPOSAL);
      await vi.advanceTimersByTimeAsync(0);
      expect(isDispatchIdle()).toBe(false);
      // The pass is bound to the prompt it was made against (CR 117.4), and the
      // AI seat's play moves the game on before the pass's turn comes.
      const queuedPass = dispatchAction(PASS, HUMAN);
      const rewindCount = useGameStore.getState().rewindCount;

      // The first game's undo settles while the second game's pass animates.
      if (settles === "answers") firstRestore.finish();
      else firstRestore.fail(new Error("the first game's worker is gone"));
      await firstUndo;
      expect(isDispatchIdle()).toBe(false);
      expect(useGameStore.getState().rewindCount).toBe(rewindCount);

      await vi.runAllTimersAsync();
      await transition;
      await queuedPass;
      // The play ran to its end on the replacement game, which the torn-down
      // game's undo did not disturb. The pass queued behind it was made against
      // the prompt before the play, so it is dropped, not sent to the new one.
      expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 2 casts Lightning Bolt"]);
      expect(useGameStore.getState().gameState).toEqual(AFTER_AI_PLAY);
      expect(
        secondGame.adapter.submitAction.mock.calls.filter(([action]) => action.type === "PassPriority"),
      ).toHaveLength(0);
      expect(isDispatchIdle()).toBe(true);
    },
  );

  it("keeps a newer game's undo in flight when one from a torn-down game settles", async () => {
    const firstGame = await startGame();
    firstGame.applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    const firstRestore = firstGame.restoresSlowly();
    const firstUndo = undoLastAction();
    await vi.advanceTimersByTimeAsync(0);

    // The player leaves, starts another game, and presses Undo there too.
    useGameStore.getState().reset();
    const secondGame = await startGame();
    secondGame.applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    const secondRestore = secondGame.restoresSlowly();
    const secondUndo = undoLastAction();
    await vi.advanceTimersByTimeAsync(0);
    expect(useGameStore.getState().pendingUndoId).not.toBeNull();

    // The first game's undo settles while the second's is still restoring.
    firstRestore.finish();
    await firstUndo;
    expect(useGameStore.getState().pendingUndoId).not.toBeNull();

    secondRestore.finish();
    await secondUndo;
    expect(useGameStore.getState().pendingUndoId).toBeNull();
  });

  it("shows the engine's own state and reports the error when the restore fails", async () => {
    const { applies, restoreFails } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);

    // The second tap reaches the engine and waits out its animation.
    applies(AFTER_SECOND_TAP, SECOND_TAP, [LIFE_LOSS]);
    const secondTap = dispatchAction(FORGE_TAP, HUMAN);
    await vi.advanceTimersByTimeAsync(0);
    expect(isDispatchIdle()).toBe(false);

    // The undo abandons the second tap, then its restore fails: the engine
    // keeps the second tap, which the store never committed.
    restoreFails(new Error("restore failed"));
    await undoLastAction();
    expect(useGameStore.getState().gameState).toEqual(AFTER_SECOND_TAP);
    expect(useAppNotificationStore.getState().notification?.description).toBe("restore failed");
    expect(useGameStore.getState().pendingUndoId).toBeNull();
    // Nothing was undone, so the history is not rewound: the first tap keeps
    // its line and its checkpoint. The abandoned second tap never committed
    // its own, and they are lost.
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}"]);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);

    await vi.runAllTimersAsync();
    await secondTap;
    expect(useGameStore.getState().gameState).toEqual(AFTER_SECOND_TAP);
  });

  it("rewinds the log and the ring when the read after a restore fails", async () => {
    const { adapter, applies } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}"]);

    // The restore succeeds; the snapshot read after it fails.
    const read = adapter.getSnapshot.getMockImplementation()!;
    adapter.getSnapshot.mockImplementationOnce(async () => {
      await read();
      throw new Error("snapshot failed");
    });
    await undoLastAction();

    // The engine holds the restored game, and so does the store: its log and
    // ring are rewound with it, and the board is read again.
    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    expect(loggedLines()).toEqual(EARLIER_LINES);
    expect(useGameStore.getState().stateHistory).toEqual([]);
    expect(useGameStore.getState().gameState).toEqual(BEFORE_FIRST_TAP);
    expect(useAppNotificationStore.getState().notification?.description).toBe("snapshot failed");
  });

  it("asks for a reload, and leaves the history alone, when the engine loses its state after the restore", async () => {
    const { adapter, applies } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    const lost: EngineLostEvent[] = [];
    const stopListening = onEngineLost((event) => lost.push(event));

    const read = adapter.getSnapshot.getMockImplementation()!;
    adapter.getSnapshot.mockImplementationOnce(async () => {
      await read();
      throw new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", false);
    });
    await undoLastAction();
    stopListening();

    expect(adapter.undoToCheckpoint).toHaveBeenCalledOnce();
    expect(lost).toEqual([{ reason: "undo", panic: undefined }]);
    expect(useAppNotificationStore.getState().notification).toBeNull();
    // The reload resumes from the saved game; until then nothing is rewound.
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}"]);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(useGameStore.getState().pendingUndoId).toBeNull();
  });

  it("hands a panic after the restore to the panic triage, and leaves the history alone", async () => {
    const { adapter, applies } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    const triaged: EngineLostEvent[] = [];
    const stopNonFatal = onNonFatalPanic((event) => triaged.push(event));
    const stopLost = onEngineLost((event) => triaged.push(event));

    const read = adapter.getSnapshot.getMockImplementation()!;
    adapter.getSnapshot.mockImplementationOnce(async () => {
      await read();
      throw new AdapterError(AdapterErrorCode.ENGINE_PANIC, "engine panicked", false, "panicked at state.rs");
    });
    await undoLastAction();
    stopNonFatal();
    stopLost();

    // Whether the triage keeps the game going or asks for a reload, the store
    // keeps the board it showed, and the history that goes with that board.
    expect(triaged).toEqual([{ reason: "undo-panic", panic: "panicked at state.rs" }]);
    expect(useAppNotificationStore.getState().notification).toBeNull();
    expect(useGameStore.getState().gameState).toEqual(AFTER_FIRST_TAP);
    expect(loggedLines()).toEqual([...EARLIER_LINES, "Player 1 taps Forest for {G}"]);
    expect(useGameStore.getState().stateHistory).toHaveLength(1);
    expect(useGameStore.getState().pendingUndoId).toBeNull();
  });

  it("asks for a reload when the board cannot be read again after a failed restore", async () => {
    const { adapter, applies, restoreFails } = await startGame();
    applies(AFTER_FIRST_TAP, FIRST_TAP);
    await dispatchAction(FOREST_TAP, HUMAN);
    const lost: EngineLostEvent[] = [];
    const stopListening = onEngineLost((event) => lost.push(event));

    restoreFails(new Error("restore failed"));
    adapter.getSnapshot.mockImplementationOnce(() => Promise.reject(new Error("worker crashed")));
    await undoLastAction();
    stopListening();

    expect(useAppNotificationStore.getState().notification?.description).toBe("restore failed");
    expect(lost).toEqual([{ reason: "undo-resync", panic: undefined }]);
  });
});
