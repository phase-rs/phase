/// <reference lib="es2024.promise" />

import { act, cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type EngineSnapshot, type GameEvent, type GameState, type PlayerId } from "../../adapter/types.ts";
import { noteAdapterEvent } from "../../animation/announcedEvents.ts";
import { director } from "../../animation/director.ts";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import { MomentAnnouncer } from "../../components/hud/MomentAnnouncer.tsx";
import { TargetsIllegalAnnouncer } from "../../components/stack/TargetsIllegalAnnouncer.tsx";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { abandonPendingDispatches, dispatchActionWithOutcome, processRemoteUpdate } from "../dispatch.ts";

const board = gameStateFactory.withPlayers(0, 1, 2);
const snapshot = (state: GameState) => ({ state, seq: nextSnapshotSeq(), legalResult: buildLegalActionsResult() });
const monarch = (player_id: PlayerId): GameEvent => ({ type: "MonarchChanged", data: { player_id } });
const initiative = (player_id: PlayerId): GameEvent => ({ type: "InitiativeTaken", data: { player_id } });
const life = (): GameEvent => ({ type: "LifeChanged", data: { player_id: 0, amount: -1 } });
const receive = (state: GameState, events: GameEvent[]) => processRemoteUpdate(snapshot(state), events);

function renderNews(withUndoFence = false) {
  render(<>
    {withUndoFence && <AnimationOverlay containerRef={{ current: null }} />}
    <TargetsIllegalAnnouncer><MomentAnnouncer /></TargetsIllegalAnnouncer>
  </>);
  return screen.getByRole("status");
}

const speak = () => dispatchActionWithOutcome({ type: "PassPriority" }, 0);
let previousView: { activePlayerId: PlayerId | null; isSpectator: boolean; playerNames: Map<number, string> };
let previousSpeed: number;

beforeEach(() => {
  const { activePlayerId, isSpectator, playerNames } = useMultiplayerStore.getState();
  previousView = { activePlayerId, isSpectator, playerNames };
  previousSpeed = usePreferencesStore.getState().animationSpeedMultiplier;
  useGameStore.getState().reset();
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, playerNames: new Map([[1, "Ada"], [2, "Lin"]]) });
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
});

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  useGameStore.getState().reset();
  useMultiplayerStore.setState(previousView);
  usePreferencesStore.setState({ animationSpeedMultiplier: previousSpeed });
  vi.restoreAllMocks();
});

it("waits for the board commit, speaks both designations, and does not repeat the news on duplicate delivery", async () => {
  const before = board.build();
  const after = board.build({ monarch: 0, initiative: 1 });
  const events = [monarch(0), initiative(1)];
  const frame = snapshot(after);
  const requested = Promise.withResolvers<void>();
  const reply = Promise.withResolvers<typeof frame>();
  const adapter = buildEngineAdapterMock(before, {
    submitAction: async () => ({ events }),
    getSnapshot: () => { requested.resolve(); return reply.promise; },
  });
  useGameStore.getState().commitEngineSnapshot(snapshot(before));
  useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [], waitingFor: null });
  const status = renderNews();
  expect(status).toHaveAttribute("aria-live", "polite");

  let run!: Promise<unknown>;
  await act(async () => {
    run = speak();
    await requested.promise;
  });
  expect(status).toBeEmptyDOMElement();
  expect(useGameStore.getState().gameState).toBe(before);

  await act(async () => {
    reply.resolve(frame);
    await run;
  });
  const own = within(status).getByText("You are now the monarch.");
  const other = within(status).getByText("Ada has the initiative.");
  expect(useGameStore.getState().gameState).toBe(after);
  await act(async () => { await processRemoteUpdate(frame, events); });
  expect(within(status).getByText("You are now the monarch.")).toBe(own);
  expect(within(status).getByText("Ada has the initiative.")).toBe(other);
});

it("does not speak a loaded holder and clears a live line on a silent spectator rewind", async () => {
  const loaded = board.onTurn(2).build({ monarch: 1 });
  const status = renderNews();
  act(() => { useGameStore.getState().commitEngineSnapshot(snapshot(loaded), { events: [monarch(1)] }); });
  expect(status).toBeEmptyDOMElement();

  const after = board.onTurn(3).build({ monarch: 2 });
  await act(async () => { await receive(after, [monarch(2)]); });
  expect(status).toHaveTextContent(/^Lin is now the monarch\.$/);
  // A spectator has no undo notification, and this replacement still has the same holder.
  await act(async () => { await receive({ ...after, turn_number: 2 }, []); });
  expect(status).toBeEmptyDOMElement();
});

it("does not speak events included with a rewind commit", async () => {
  const before = board.onTurn(3).build({ initiative: 1 });
  const rewound = board.onTurn(2).build({ monarch: 2, initiative: 1 });
  useGameStore.getState().commitEngineSnapshot(snapshot(before));
  const status = renderNews();
  await act(async () => { await receive({ ...before, initiative: 0 }, [initiative(0)]); });
  expect(status).toHaveTextContent(/^You have the initiative\.$/);

  act(() => {
    const store = useGameStore.getState();
    store.commitEngineSnapshot(snapshot(rewound), {
      events: [monarch(2), initiative(1)],
      extraState: { rewindCount: store.rewindCount + 1 },
    });
  });
  expect(status).toBeEmptyDOMElement();
});

it.each(["reconnect", "undo"] as const)("does not speak updates overtaken by %s or their replay", async (cut) => {
  const before = board.build();
  const after = board.build({ initiative: 0 });
  const event = initiative(0);
  const submitted = Promise.withResolvers<void>();
  const release = Promise.withResolvers<{ events: GameEvent[] }>();
  const earlier = snapshot(before);
  const adapter = buildEngineAdapterMock(before, {
    submitAction: () => { submitted.resolve(); return release.promise; },
    getSnapshot: async () => earlier,
  });
  useGameStore.getState().commitEngineSnapshot(earlier);
  useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [], waitingFor: null });
  const status = renderNews(true);
  await act(async () => {
    const run = speak();
    await submitted.promise;
    const queued = receive(after, [event]);
    if (cut === "reconnect") noteAdapterEvent({ type: "reconnecting" });
    else useGameStore.setState({ pendingUndoId: 1 });
    release.resolve({ events: [] });
    await Promise.all([run, queued]);
  });
  expect(useGameStore.getState().gameState).toBe(after);
  expect(status).toBeEmptyDOMElement();

  await act(async () => {
    useGameStore.setState({ pendingUndoId: null });
    await receive(before, []);
    await receive(after, [event]);
  });
  expect(status).toBeEmptyDOMElement();
  await act(async () => {
    await receive(before, []);
    await receive(after, [initiative(0)]);
  });
  expect(status).toHaveTextContent(/^You have the initiative\.$/);
});

it("speaks only the final holder in combined live updates", async () => {
  const before = board.build({ monarch: 0 });
  const after = board.build({ monarch: 2 });
  const entered = Promise.withResolvers<void>();
  const unblock = Promise.withResolvers<void>();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  vi.spyOn(director, "play").mockResolvedValue(undefined).mockImplementationOnce(() => {
    entered.resolve();
    return unblock.promise;
  });
  useGameStore.getState().commitEngineSnapshot(snapshot(before));
  const status = renderNews();

  await act(async () => {
    const running = receive(before, [life()]);
    await entered.promise;
    try {
      const queued = Array.from({ length: 3 }, () => receive(before, [life()]));
      queued.push(receive(board.build({ monarch: 1 }), [monarch(1)]));
      queued.push(receive(after, [monarch(2)]));
      unblock.resolve();
      await Promise.all([running, ...queued]);
    } finally {
      unblock.resolve();
    }
  });
  expect(useGameStore.getState().gameState).toBe(after);
  expect(status).toHaveTextContent(/^Lin is now the monarch\.$/);
});

it("keeps the ordered host's own designation alongside a follow-up publication", async () => {
  const before = board.build();
  const after = board.build({ initiative: 1, monarch: 2 });
  const followUps: Promise<void>[] = [];
  const adapter = buildEngineAdapterMock(after, {
    queuedMomentPublication: "ordered-authority",
    submitAction: async () => {
      followUps.push(receive(after, [monarch(2)]));
      return { events: [initiative(1)], delivery: "advanced" };
    },
  });
  useGameStore.getState().commitEngineSnapshot(snapshot(before));
  useGameStore.setState({ adapter, gameMode: "p2p-host", waitingFor: null, aiSeatIds: [] });
  const status = renderNews();
  await act(async () => {
    await expect(speak()).resolves.toEqual({ status: "superseded", cause: "later-board" });
    await Promise.all(followUps);
  });
  expect(within(status).getByText("Ada has the initiative.")).toBeInTheDocument();
  expect(within(status).getByText("Lin is now the monarch.")).toBeInTheDocument();
});

it.each([
  { route: "an ordered host's earlier publication", ordered: true, exact: false, news: true },
  { route: "a guest's exact cached frame", ordered: false, exact: true, news: true },
  { route: "a guest's different frame at the same sequence", ordered: false, exact: false, news: false },
])("respects $route when the original arrival has merged", async ({ ordered, exact, news }) => {
  const before = board.build({ monarch: 0 });
  const after = board.build({ monarch: 2 });
  const arrivals: Promise<void>[] = [];
  const duringPlayback = Promise.withResolvers<void>();
  const played = Promise.withResolvers<void>();
  let designation: EngineSnapshot | undefined;
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  vi.spyOn(director, "play").mockResolvedValue(undefined).mockImplementationOnce(() => {
    duringPlayback.resolve();
    return played.promise;
  });
  const adapter = buildEngineAdapterMock(before, {
    queuedMomentPublication: ordered ? "ordered-authority" : undefined,
    submitAction: async () => {
      for (let i = 0; i < 4; i++) arrivals.push(receive(before, [life()]));
      designation = snapshot(after);
      arrivals.push(processRemoteUpdate(designation, [monarch(2)]));
      return { events: [life()], delivery: "advanced" };
    },
    getSnapshot: async () => {
      if (!designation) throw new Error("No designation frame was queued");
      return ordered ? snapshot(after) : exact ? designation : { ...designation };
    },
  });
  useGameStore.getState().commitEngineSnapshot(snapshot(before));
  useGameStore.setState({ adapter, gameMode: ordered ? "p2p-host" : "draft-match", waitingFor: null, aiSeatIds: [] });
  const status = renderNews();

  await act(async () => {
    const run = speak();
    await duringPlayback.promise;
    try {
      // The queue now replaces the frame it was carrying, while the reply keeps the older one.
      arrivals.push(receive(after, [life()]));
      played.resolve();
      await run;
      await Promise.all(arrivals);
    } finally {
      played.resolve();
    }
  });
  expect(useGameStore.getState().gameState).toBe(after);
  if (news) expect(status).toHaveTextContent(/^Lin is now the monarch\.$/);
  else expect(status).toBeEmptyDOMElement();
});
