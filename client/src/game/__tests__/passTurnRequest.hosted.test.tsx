import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { createRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState, InteractionSubmission } from "../../adapter/types";
import { PROTOCOL_VERSION, WebSocketAdapter } from "../../adapter/ws-adapter";
import * as choreography from "../../animation/choreography";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { useAnimationStore } from "../../stores/animationStore";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { buildStackEntry, gameStateFactory, recommendedPassView } from "../../test/factories/gameStateFactory";
import { resetStackThroughput } from "../../utils/stackThroughput";
import { isAutomaticPassHeld } from "../automaticPassHold";
import { abandonPendingDispatches, dispatchAction, dispatchActionForGameSession, isDispatchIdle } from "../dispatch";
import { createGameLoopController } from "../controllers/gameLoopController";
import { dispatchPassTurn } from "../passTurnRequest";

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
}));

// Only the socket is simulated: the production adapter owns its real single
// submission slot, acknowledgment handling and suppression of self stateChanged.
class HostedSocket extends EventTarget {
  static OPEN = 1;
  static CLOSED = 3;
  static last: HostedSocket;
  readyState = HostedSocket.OPEN;
  binaryType = "blob";
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  send = vi.fn();
  close = vi.fn();

  constructor() {
    super();
    HostedSocket.last = this;
  }

  deliver(frame: unknown) {
    const data = JSON.stringify(frame);
    const handler = this.onmessage;
    this.onmessage = null;
    this.dispatchEvent(new MessageEvent("message", { data }));
    this.onmessage = handler;
    handler?.({ data });
  }
}

const OFFER = {
  interactionId: "pass-turn.0.1" as InteractionSubmission["interactionId"],
  response: { type: "choose", data: { choiceId: "pass-turn.0.1.pass-turn" } },
} as InteractionSubmission;
const REPLACEMENT = {
  interactionId: "pass-turn.0.2" as InteractionSubmission["interactionId"],
  response: { type: "choose", data: { choiceId: "pass-turn.0.2.pass-turn" } },
} as InteractionSubmission;
const bolt = gameObjectFactory.instant().named("Lightning Bolt").ownedBy(1).withId(91).build({ zone: "Stack" });
const board = gameStateFactory.withPlayers(0, 1).withObjects(bolt)
  .withStack(buildStackEntry({ id: 501, source_id: bolt.id, controller: 1 }))
  .activePlayer(1).priority(0).onTurn(3).build();
const offered: GameState = { ...board, derived: { ...board.derived, pass_turn_submission: OFFER } };
const resolved = gameStateFactory.withPlayers({ id: 0, life: 17 }, { id: 1, graveyard: [bolt.id] })
  .withObjects(gameObjectFactory.instant().named("Lightning Bolt").ownedBy(1).withId(bolt.id).inGraveyard().build())
  .activePlayer(1).priority(0).onTurn(3).build();
const resolution: GameEvent[] = [
  // The engine reports a hit's life loss before its damage, naming the source.
  { type: "LifeChanged", data: { player_id: 0, amount: -3, damage_source: bolt.id } },
  { type: "DamageDealt", data: { source_id: bolt.id, target: { Player: 0 }, amount: 3, is_combat: false } },
  { type: "ZoneChanged", data: { object_id: bolt.id, from: "Stack", to: "Graveyard" } },
];

async function flush() {
  for (let i = 0; i < 40; i++) await Promise.resolve();
}

function Keyboard() {
  useKeyboardShortcuts();
  return null;
}

let adapter: WebSocketAdapter | undefined;
const initialPreferences = usePreferencesStore.getState();

async function host() {
  adapter = new WebSocketAdapter("wss://localhost:9374/ws", "join",
    { main_deck: [], sideboard: [] }, "GAME01", undefined, undefined, undefined,
    { stateCodecSessionProvider: null });
  const initialized = adapter.initialize();
  await flush();
  const socket = HostedSocket.last;
  socket.deliver({ type: "ServerHello", data: {
    server_version: "0.0.0-test", build_commit: "test", protocol_version: PROTOCOL_VERSION, mode: "Full",
  } });
  await flush();
  socket.deliver({ type: "GameStarted", data: { state_revision: 1, state: offered, your_player: 0 } });
  await initialized;
  useGameStore.setState({ adapter, gameMode: "online", gameId: null, pendingUndoId: null });
  useGameStore.getState().commitEngineSnapshot(await adapter.getSnapshot());
  const selfUpdates = vi.fn();
  adapter.onEvent((event) => { if (event.type === "stateChanged") selfUpdates(event); });
  const submit = vi.spyOn(adapter, "submitInteraction");
  return { adapter, socket, selfUpdates, submit };
}

function acknowledge(
  socket: HostedSocket,
  state: GameState,
  revision: number,
  events: GameEvent[] = [],
  extra: Record<string, unknown> = {},
) {
  socket.deliver({ type: "StateUpdate", data: { state_revision: revision, state, events, legal_actions: [], ...extra } });
}

function submissions(socket: HostedSocket) {
  return socket.send.mock.calls.map(([raw]) => JSON.parse(raw as string) as {
    type: string; data: { submission?: InteractionSubmission };
  }).filter((frame) => frame.type === "Action" || frame.type === "Interaction");
}

beforeEach(() => {
  vi.stubGlobal("WebSocket", HostedSocket);
  abandonPendingDispatches();
  useGameStore.getState().reset();
  useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, actionPending: false });
  useUiStore.setState({ pendingAbilityChoice: null, helpSheetOpen: false });
  usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows", animationSpeedMultiplier: 1,
    cardAnimationStyle: "classic", vfxQuality: "minimal" });
  resetStackThroughput();
});

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  adapter?.dispose();
  adapter = undefined;
  useGameStore.getState().reset();
  usePreferencesStore.setState(initialPreferences);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("hosted Pass turn", () => {
  it.each([false, true])("F2: Enter queues behind a preference write (replacement=%s)", async (replace) => {
    const { adapter, socket, submit, selfUpdates } = await host();
    render(<Keyboard />);
    const preference = dispatchActionForGameSession({ type: "SetPriorityPassingMode", data: { mode: "Standard" } },
      adapter, useGameStore.getState().gameSessionGeneration, 0);
    await flush();
    expect(submissions(socket).map((frame) => frame.type)).toEqual(["Action"]);
    const captured = useGameStore.getState().gameState?.derived?.pass_turn_submission;

    fireEvent.keyDown(document.body, { key: "Enter", code: "Enter" });
    await flush();
    expect(submit).not.toHaveBeenCalled();
    expect(isAutomaticPassHeld()).toBe(true);
    expect(useAppNotificationStore.getState().notification).toBeNull();

    const afterPreference = replace
      ? { ...offered, derived: { ...offered.derived, pass_turn_submission: REPLACEMENT } }
      : { ...offered, priority_passing_modes: { 0: "Standard" as const } };
    acknowledge(socket, afterPreference, 2);
    await preference;
    await flush();
    if (replace) {
      expect(submit).not.toHaveBeenCalled();
      expect(submissions(socket).map((frame) => frame.type)).toEqual(["Action"]);
      expect(useGameStore.getState().gameState?.derived?.pass_turn_submission).toEqual(REPLACEMENT);
      expect(useGameStore.getState().gameState?.stack).toEqual(offered.stack);
      expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
    } else {
      expect(submit).toHaveBeenCalledExactlyOnceWith(OFFER, 0);
      // The adapter receives the captured object itself, not a rebuilt equivalent.
      expect(submit.mock.calls[0][0]).toBe(captured);
      expect(submissions(socket).map((frame) => frame.type)).toEqual(["Action", "Interaction"]);
      expect(submissions(socket)[1].data.submission).toEqual(OFFER);
      acknowledge(socket, afterPreference, 3);
      await flush();
    }
    expect(isDispatchIdle()).toBe(true);
    expect(isAutomaticPassHeld()).toBe(false);
    expect(selfUpdates).not.toHaveBeenCalled();
    expect(useAppNotificationStore.getState().notification).toBeNull();
  });

  // The game loop's pass is queued behind a preference write before the press:
  // first in line, it must still give way to the press.
  it("an automatic pass already queued gives way to a Pass turn press", async () => {
    const { adapter, socket, submit } = await host();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const view = recommendedPassView("t.0.1", 0);
    const recommended = { auto_pass_recommended: true, viewer_interaction: view };
    useGameStore.setState({ autoPassRecommended: true, viewerInteraction: view });
    render(<Keyboard />);

    const preference = dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } },
      adapter, useGameStore.getState().gameSessionGeneration, 0);
    await flush();
    const automatic = dispatchAction({ type: "PassPriority" }, 0, { automated: true });
    fireEvent.keyDown(document.body, { key: "Enter", code: "Enter" });
    await flush();
    expect(submit).not.toHaveBeenCalled();

    acknowledge(socket, offered, 2, [], recommended);
    await preference;
    await flush();
    expect(submit).toHaveBeenCalledExactlyOnceWith(OFFER, 0);
    expect(submissions(socket).map((frame) => frame.type)).toEqual(["Action", "Interaction"]);

    const armed: GameState = {
      ...resolved,
      auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
    };
    acknowledge(socket, armed, 3, resolution);
    await flush();
    await automatic;
    expect(useGameStore.getState().gameState?.stack).toEqual([]);
    expect(useGameStore.getState().gameState?.players[0].life).toBe(17);
    expect(useGameStore.getState().gameState?.auto_pass?.[0]).toEqual(armed.auto_pass?.[0]);
    expect(submit).toHaveBeenCalledOnce();
    expect(isDispatchIdle()).toBe(true);
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it.each([true, false])("a card lift blocks a queued pass only if automated (automated=%s)", async (automated) => {
    const { adapter, socket } = await host();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const view = recommendedPassView("t.0.1", 0);
    const recommended = { auto_pass_recommended: true, viewer_interaction: view };
    useGameStore.setState({ autoPassRecommended: true, viewerInteraction: view });

    const preference = dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } },
      adapter, useGameStore.getState().gameSessionGeneration, 0);
    await flush();
    const pass = dispatchAction({ type: "PassPriority" }, 0, { automated });
    await flush();
    expect(submissions(socket).map((frame) => frame.type)).toEqual(["Action"]);
    useUiStore.getState().acquireCardGestureHold("test", { hidesPreview: true });
    try {
      acknowledge(socket, offered, 2, [], recommended);
      await preference;
      await flush();
      const frames = submissions(socket);
      // Acknowledge even an unexpected send so the regression fails on the
      // submission assertion, not on an unresolved promise.
      if (frames.some((frame) => frame.type === "Interaction")) acknowledge(socket, offered, 3, [], recommended);
      expect(frames.map((frame) => frame.type)).toEqual(automated ? ["Action"] : ["Action", "Interaction"]);
      await pass;
      expect(isDispatchIdle()).toBe(true);
    } finally {
      useUiStore.getState().releaseCardGestureHold("test");
    }
  });

  it("F3: a bound Pass turn presents Lightning Bolt damage once before committing its board", async () => {
    const { socket, submit, selfUpdates } = await host();
    vi.useFakeTimers();
    const present = vi.spyOn(choreography, "presentEffect");
    render(<AnimationOverlay containerRef={createRef<HTMLDivElement>()} />);
    let pressed!: Promise<void>;
    await act(async () => {
      pressed = dispatchPassTurn();
      await flush();
      acknowledge(socket, resolved, 2, resolution);
      await flush();
    });
    expect(submit).toHaveBeenCalledExactlyOnceWith(OFFER, 0);
    expect(present.mock.calls.filter(([effect]) => effect.event.type === "DamageDealt")
      .map(([effect]) => effect.event)).toEqual([resolution[1]]);
    expect(screen.getAllByText("-3")).toHaveLength(1);
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    expect(useGameStore.getState().gameState?.players[0].life).toBe(20);
    expect(useGameStore.getState().gameState?.stack).toEqual(offered.stack);

    await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
    await pressed;
    expect(useGameStore.getState().gameState?.players[0].life).toBe(17);
    expect(useGameStore.getState().gameState?.stack).toEqual([]);
    expect(useGameStore.getState().gameState?.objects[bolt.id].zone).toBe("Graveyard");
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(present.mock.calls.filter(([effect]) => effect.event.type === "DamageDealt")).toHaveLength(1);
    expect(useGameStore.getState().eventHistory.filter((event) => event.type === "DamageDealt")).toEqual([resolution[1]]);
    expect(submissions(socket).map((frame) => frame.type)).toEqual(["Interaction"]);
    expect(selfUpdates).not.toHaveBeenCalled();
  });
});

describe("hosted standing AutoPass", () => {
  it("retries the same offer after a queued pass gives way to a card lift", async () => {
    const { adapter, socket } = await host();
    vi.useFakeTimers();
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const view = recommendedPassView("t.0.1", 0);
    useGameStore.setState({ autoPassRecommended: true, viewerInteraction: view });
    // The local seat holds priority, so the controller treats the window as its own.
    const held = useGameStore.getState().gameState!;
    useGameStore.setState({
      // Auto-pass is the engine's, never a saved preference.
      gameState: { ...held, priority_player: 0, priority_passing_modes: { 0: "AutoPass" } },
      waitingFor: { type: "Priority", data: { player: 0 } },
    });
    const controller = createGameLoopController({ mode: "online" });
    const owner = "held card";
    const passes = () => submissions(socket).flatMap(({ data }) => data.submission ? [data.submission] : []);
    const failPending = () => socket.deliver({ type: "ActionFailed", data: { message: "Try again" } });
    const livePass = {
      interactionId: "priority",
      response: { type: "choose", data: { choiceId: "t.0.1" } },
    };
    controller.start();
    try {
      for (let attempt = 1; attempt <= 2; attempt++) {
        await vi.advanceTimersByTimeAsync(1_000);
        expect(passes()).toHaveLength(attempt);
        failPending();
        await flush();
      }
      expect(passes()).toEqual([livePass, livePass]);

      const preference = dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } },
        adapter, useGameStore.getState().gameSessionGeneration, 0).then(() => "settled", () => "refused");
      await vi.advanceTimersByTimeAsync(1_000); // The third beat queues behind the write.
      expect(submissions(socket).map(({ type }) => type)).toEqual(["Interaction", "Interaction", "Action"]);
      useUiStore.getState().acquireCardGestureHold(owner, { hidesPreview: true });
      failPending();
      expect(await preference).toBe("refused");
      await vi.advanceTimersByTimeAsync(1_000);
      expect(passes()).toEqual([livePass, livePass]);
      expect(isDispatchIdle()).toBe(true);
      expect(useGameStore.getState().viewerInteraction).toBe(view);

      useUiStore.getState().releaseCardGestureHold(owner);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(passes()).toEqual([livePass, livePass, livePass]);

      failPending();
      await vi.advanceTimersByTimeAsync(1_000);
      expect(passes()).toHaveLength(3);
    } finally {
      controller.dispose();
      useUiStore.getState().releaseCardGestureHold(owner);
    }
  });
});
