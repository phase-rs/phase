import { beforeEach, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, SubmitResult } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import type { InteractionSubmission } from "../../adapter/generated/interaction";
import { getPlayerId } from "../../hooks/usePlayerId";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildGameState, buildLegalActionsResult, buildPriorityWaitingFor } from "../../test/factories/gameStateFactory";
import {
  abandonPendingDispatches, dispatchAction, dispatchActionForGameSession, dispatchActionRun, dispatchActionWithOutcome, dispatchInteraction,
} from "../dispatch";

const HELD: GameAction = { type: "SetLoopRecordingKey", data: { key: { Held: { scope: "AllTurns" } } } };
const STOPS_A = { type: "SetPhaseStops", data: { stops: ["Upkeep"] } } as unknown as GameAction;
const STOPS_B = { type: "SetPhaseStops", data: { stops: [] } } as unknown as GameAction;
const ABILITY = { type: "ActivateAbility", data: { source_id: 7, ability_index: 0 } } as unknown as GameAction;
const UNLISTED = { type: "ActivateAbility", data: { source_id: 9, ability_index: 0 } } as unknown as GameAction;
const UNLISTED2 = { type: "ActivateAbility", data: { source_id: 11, ability_index: 0 } } as unknown as GameAction;
const PASS: GameAction = { type: "PassPriority" };

beforeEach(() => {
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

/**
 * A mocked engine whose every reply waits on a gate. Each opened gate is one
 * engine answer; with `rotate` it rotates the viewer's decision ids, as an
 * answer does, otherwise it keeps them, as a key edge does. Every snapshot is a
 * new prompt object.
 */
function harness({ rotate, promptPlayer = getPlayerId() }: { rotate: boolean; promptPlayer?: number }) {
  const viewer = getPlayerId();
  let answers = 0;
  const id = () => `d.${rotate ? answers : 0}`;
  const stateFor = () => {
    const state = buildGameState({
      waiting_for: buildPriorityWaitingFor({ data: { player: promptPlayer } } as never),
      priority_player: promptPlayer,
    });
    (state as unknown as { derived: Record<string, unknown> }).derived = {
      ...((state as unknown as { derived?: Record<string, unknown> }).derived ?? {}),
      pass_submission: { interactionId: id(), response: { type: "choose", data: { choiceId: "pass" } } },
    };
    return state;
  };
  const legalFor = () => {
    const legal = buildLegalActionsResult({ actions: [PASS, ABILITY] });
    Object.assign(legal, {
      viewerInteraction: { interactionIds: [id()], canSubmit: true, authorizedSubmitters: [viewer] },
      autoPassRecommended: true,
    });
    return legal;
  };
  const gates: Array<() => void> = [];
  const gate = (): Promise<SubmitResult> => new Promise((resolve) => {
    gates.push(() => {
      answers += 1;
      resolve({ events: [], log_entries: [] });
    });
  });
  const submitAction = vi.fn((_action: GameAction, _actor?: number) => gate());
  const submitInteraction = vi.fn((_submission: InteractionSubmission, _actor?: number) => gate());
  const adapter = {
    initialize: vi.fn().mockResolvedValue(undefined),
    initializeGame: vi.fn().mockResolvedValue({ events: [] } as SubmitResult),
    restoreState: vi.fn(),
    dispose: vi.fn(),
    submitAction,
    submitInteraction,
    getState: vi.fn(async () => stateFor()),
    getLegalActions: vi.fn(async () => legalFor()),
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => ({ state: stateFor(), legalResult: legalFor(), seq: nextSnapshotSeq() })),
  } as unknown as EngineAdapter;
  const initial = stateFor();
  const legal = legalFor();
  useGameStore.setState({
    gameId: null, gameMode: "ai", adapter, gameState: initial, waitingFor: initial.waiting_for,
    legalActions: legal.actions, viewerInteraction: (legal as unknown as { viewerInteraction: never }).viewerInteraction,
    autoPassRecommended: true,
    events: [], eventHistory: [], logHistory: [], nextLogSeq: 0, stateHistory: [], turnCheckpoints: [],
    lastCommittedSeq: 0,
  });
  const { gameSessionGeneration } = useGameStore.getState();
  const preference = (action: GameAction) => dispatchActionForGameSession(action as never, adapter, gameSessionGeneration);
  const answerOne = () => gates.shift()!();
  const drain = async (sends: Promise<unknown>[]) => {
    for (let i = 0; i < 12; i++) {
      await new Promise((done) => setTimeout(done, 5));
      while (gates.length) answerOne();
    }
    return Promise.all(sends);
  };
  const sentActions = () => submitAction.mock.calls.map(([action]) => action);
  return { viewer, submitAction, submitInteraction, preference, answerOne, drain, sentActions };
}

it("sends an identical preference repeated across a key edge's commit once (C2)", async () => {
  const h = harness({ rotate: false });
  const sends: Promise<unknown>[] = [h.preference(HELD)];
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  const prompt = useGameStore.getState().waitingFor;
  sends.push(h.preference(STOPS_A));
  h.answerOne();
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(2));
  expect(useGameStore.getState().waitingFor).not.toBe(prompt);
  expect(useGameStore.getState().viewerInteraction?.interactionIds).toEqual(["d.0"]);

  sends.push(h.preference(STOPS_A));
  await h.drain(sends);

  expect(h.sentActions()).toEqual([HELD, STOPS_A]);
});

it("keeps one ability activation when an automated pass is admitted between the clicks (C3)", async () => {
  const h = harness({ rotate: true });
  const sends: Promise<unknown>[] = [dispatchAction(ABILITY, h.viewer)];
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  sends.push(dispatchAction(PASS, h.viewer, { automated: true }));
  sends.push(dispatchAction(ABILITY, h.viewer));
  await h.drain(sends);

  expect(h.sentActions().filter((action) => action.type === "ActivateAbility")).toEqual([ABILITY]);
});

it.each([
  ["no commit", false, [HELD, STOPS_A, STOPS_B, STOPS_A]],
  ["a commit that keeps the ids", true, [HELD, STOPS_A, STOPS_B, STOPS_A]],
] as const)("sends A, B, A as three preferences across %s (K1, K2)", async (_shape, commit, expected) => {
  const h = harness({ rotate: false });
  const sends: Promise<unknown>[] = [h.preference(HELD)];
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  sends.push(h.preference(STOPS_A));
  if (commit) {
    h.answerOne();
    await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(2));
  }
  sends.push(h.preference(STOPS_B));
  sends.push(h.preference(STOPS_A));
  await h.drain(sends);

  expect(h.sentActions()).toEqual(expected);
});

it("sends a preference double click with no commit between once (K3)", async () => {
  const h = harness({ rotate: false });
  const sends: Promise<unknown>[] = [h.preference(HELD)];
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  sends.push(h.preference(STOPS_A));
  sends.push(h.preference(STOPS_A));
  await h.drain(sends);

  expect(h.sentActions()).toEqual([HELD, STOPS_A]);
});

it.each([
  ["rotated", true, { status: "superseded", cause: "queue-dropped" }, [HELD]],
  ["kept", false, { status: "applied" }, [HELD, UNLISTED]],
] as const)("decides an unlisted viewer answer queued behind a key edge whose ids were %s (K5)", async (_ids, rotate, outcome, sent) => {
  const h = harness({ rotate });
  const sends: Promise<unknown>[] = [h.preference(HELD)];
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  const answer = dispatchActionWithOutcome(UNLISTED, h.viewer);
  sends.push(answer);
  await h.drain(sends);

  expect(await answer).toEqual(outcome);
  expect(h.sentActions()).toEqual(sent);
});

it.each([
  ["a concession", "Concede", { status: "applied" }],
  ["an unlisted answer", "unlisted", { status: "superseded", cause: "queue-dropped" }],
] as const)("decides %s queued behind an answer that rotates the viewer's ids", async (_label, kind, outcome) => {
  const h = harness({ rotate: true });
  const command = kind === "Concede"
    ? { type: "Concede", data: { player_id: h.viewer } } as unknown as GameAction
    : UNLISTED;
  const sends: Promise<unknown>[] = [dispatchAction(ABILITY, h.viewer)];
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  const queued = dispatchActionWithOutcome(command, h.viewer);
  sends.push(queued);
  await h.drain(sends);

  expect(await queued).toEqual(outcome);
  expect(h.sentActions()).toEqual(outcome.status === "applied" ? [ABILITY, command] : [ABILITY]);
});

it.each([
  ["unlisted", UNLISTED, { status: "superseded", cause: "queue-dropped" }],
  ["listed", ABILITY, { status: "applied" }],
] as const)("decides another seat's %s command by the prompt object and membership (K6)", async (_listed, command, outcome) => {
  const other = getPlayerId() + 1;
  const h = harness({ rotate: false, promptPlayer: other });
  const sends: Promise<unknown>[] = [h.preference(HELD)];
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  const answer = dispatchActionWithOutcome(command, other);
  sends.push(answer);
  await h.drain(sends);

  expect(await answer).toEqual(outcome);
  expect(h.sentActions().filter((action) => action.type === "ActivateAbility")).toEqual(
    outcome.status === "applied" ? [command] : [],
  );
});

it("queues a prompt answer behind a key edge and sends an identical repeat once (PI)", async () => {
  const h = harness({ rotate: false });
  const submission = { interactionId: "d.0", response: { type: "choose", data: { choiceId: "x" } } } as unknown as InteractionSubmission;
  const sends: Promise<unknown>[] = [h.preference(HELD)];
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  const prompt = useGameStore.getState().waitingFor;
  const first = dispatchInteraction(submission);
  const repeat = dispatchInteraction(submission);
  await new Promise((done) => setTimeout(done, 20));
  expect(h.submitInteraction).not.toHaveBeenCalled();
  h.answerOne();
  await vi.waitFor(() => expect(h.submitInteraction).toHaveBeenCalledTimes(1));
  expect(useGameStore.getState().waitingFor).not.toBe(prompt);
  await h.drain(sends);

  expect(await first).toEqual({ status: "applied" });
  expect(await repeat).toEqual({ status: "stale" });
  expect(h.submitInteraction).toHaveBeenCalledTimes(1);
});

it.each([false, true])("settles a run and sends nothing more once a dispatch boundary crosses it (abandon %s)", async (abandon) => {
  const h = harness({ rotate: true });
  const pending = [ABILITY, UNLISTED];
  let settled = false;
  const run = dispatchActionRun(() => pending.shift(), h.viewer).then(() => { settled = true; });
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  if (abandon) abandonPendingDispatches();
  await h.drain([run]);

  expect(settled).toBe(true);
  expect(h.sentActions()).toEqual(abandon ? [ABILITY] : [ABILITY, UNLISTED]);
});

it.each([
  ["duplicates the click", [ABILITY, UNLISTED]],
  ["answers the decision the click ends", [UNLISTED, UNLISTED2]],
] as const)("sends a whole run admitted behind a click in flight whose first action %s", async (_label, actions) => {
  const h = harness({ rotate: true });
  const click = dispatchAction(ABILITY, h.viewer);
  await vi.waitFor(() => expect(h.submitAction).toHaveBeenCalledTimes(1));
  const pending = [...actions];
  let settled = false;
  const run = dispatchActionRun(() => pending.shift(), h.viewer).then(() => { settled = true; });
  await h.drain([click, run]);

  expect(settled).toBe(true);
  expect(h.sentActions()).toEqual([ABILITY, ...actions]);
});

it("settles a spectator's run without reading or sending it", async () => {
  const h = harness({ rotate: true });
  useGameStore.setState({ gameMode: "spectate" });
  const pending = [ABILITY];
  let settled = false;
  const run = dispatchActionRun(() => pending.shift(), h.viewer).then(() => { settled = true; });
  await h.drain([run]);

  expect(settled).toBe(true);
  expect(h.sentActions()).toEqual([]);
  expect(pending).toEqual([ABILITY]);
});
