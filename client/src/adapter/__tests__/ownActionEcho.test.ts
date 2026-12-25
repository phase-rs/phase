/**
 * An authority that both answers a command and publishes its result hands the
 * client one frame twice: as the reply to `submitAction` and as a `stateChanged`
 * event. The desktop app does this in a resumed solo game and in a hosted P2P
 * game. Whichever route the store sees first must record the frame, and the other
 * must not record or sound it again (#12556).
 *
 * The adapters, dispatch queue and store are real; only the sidecar sockets are not.
 */
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from "vitest";

import { audioManager } from "../../audio/AudioManager";
import { abandonPendingDispatches, dispatchAction, processRemoteUpdate } from "../../game/dispatch";
import type { PhaseSocketTransport } from "../../services/openPhaseSocket";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildGameState, buildPassOffer, buildPriorityWaitingFor } from "../../test/factories/gameStateFactory";
import type { EngineAdapter, GameAction, GameEvent, GameLogEntry } from "../types";
import { P2PHostAdapter } from "../p2p-adapter";
import { PROTOCOL_VERSION, WebSocketAdapter } from "../ws-adapter";

vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
}));

class SidecarSocket extends EventTarget {
  readyState = 1;
  binaryType: BinaryType = "blob";
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  send = vi.fn();
  close = vi.fn();

  constructor(readonly url: string) {
    super();
  }

  deliver(frame: unknown) {
    const data = JSON.stringify(frame);
    // The handshake listens for "message"; the adapter then takes over `onmessage`.
    // A handler installed during this frame's dispatch must not see the frame again.
    const handler = this.onmessage;
    this.onmessage = null;
    this.dispatchEvent(new MessageEvent("message", { data }));
    this.onmessage = handler;
    handler?.({ data });
  }
}

const FULL_KEY = { game_code: "NATIVE", generation: 1 };
const HELLO = {
  type: "ServerHello",
  data: {
    server_version: "0.0.0-test",
    build_commit: "testhash",
    protocol_version: PROTOCOL_VERSION,
    mode: "Full",
    command_correlation: "CommandIdV1",
  },
};

interface Seat {
  adapter: WebSocketAdapter;
  socket: () => SidecarSocket;
}

interface Frame {
  revision: number;
  events: GameEvent[];
  log: string[];
  /** Index of this seat's command the frame answers; omitted for another seat's action. */
  answers?: number;
  /** Overrides for the frame's payload. */
  data?: object;
}

interface Table {
  adapter: EngineAdapter;
  /** How many commands this seat has sent. */
  sent: () => number;
  /** Delivers one server frame to every seat's socket. */
  deliver: (frame: Frame) => void;
}

/** Lets promise chains run without letting a timer fire. */
async function drainMicrotasks() {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

/** Lets the dispatch queue, and the host's fan-out to it, finish. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 60));

function openSeat(playerId: number, callerManagedTerminalDelivery: boolean): Seat {
  let socket!: SidecarSocket;
  const adapter = new WebSocketAdapter(
    "native-engine", "join", { main_deck: [], sideboard: [] }, undefined, undefined, undefined, "P",
    {
      nativePregame: {
        kind: "reconnect",
        gameCode: "NATIVE",
        playerId,
        playerToken: `t${playerId}`,
        fullKey: FULL_KEY,
        socketFactory: () => (socket = new SidecarSocket("native-engine")) as unknown as PhaseSocketTransport,
        ...(callerManagedTerminalDelivery ? { callerManagedTerminalDelivery } : {}),
      },
    },
  );
  return { adapter, socket: () => socket };
}

async function startSeat({ socket }: Seat, playerId: number, attached: Promise<unknown>) {
  await drainMicrotasks();
  socket().deliver(HELLO);
  await drainMicrotasks();
  socket().deliver({
    type: "GameStarted",
    data: {
      state_revision: 1,
      state: buildGameState(),
      your_player: playerId,
      player_token: `t${playerId}`,
      full_key: FULL_KEY,
      events: [],
    },
  });
  await attached;
}

function tableFor(adapter: EngineAdapter, seats: Seat[]): Table {
  const commands = () => seats[0].socket().send.mock.calls
    .map(([frame]) => JSON.parse(frame as string) as { type: string; command_id: string })
    .filter(({ type }) => type === "Action" || type === "Interaction");
  return {
    adapter,
    sent: () => commands().length,
    deliver: ({ revision, events, log, answers, data }) => {
      for (const [index, { socket }] of seats.entries()) {
        socket().deliver({
          type: "StateUpdate",
          data: {
            state_revision: revision,
            full_key: FULL_KEY,
            state: buildGameState(),
            events,
            log_entries: log.map(logEntry),
            ...data,
          },
          ...(answers !== undefined && index === 0 ? { command_id: commands()[answers].command_id } : {}),
        });
      }
    },
  };
}

async function openResumedSolo(): Promise<Table> {
  const seat = openSeat(0, false);
  seat.adapter.onEvent((event) => {
    if (event.type === "stateChanged") {
      void processRemoteUpdate(event.snapshot, event.events, event.logEntries, event.rewindTargets);
    }
  });
  await startSeat(seat, 0, seat.adapter.initialize());
  return tableFor(seat.adapter, [seat]);
}

async function openDesktopHost(): Promise<Table> {
  const deck = { main_deck: [], sideboard: [] };
  const host = new P2PHostAdapter(
    { player: deck, opponent: deck, ai_decks: [] },
    { on() {}, off() {}, destroy() {} } as never,
    () => () => {},
    2,
    undefined, undefined, undefined, undefined, undefined, undefined, undefined,
    {},
  );
  const internals = host as unknown as {
    gameRunState: string;
    nativeInitialSetupPending: boolean;
    nativeBridge: { attachClient(client: unknown): Promise<unknown> };
  };
  internals.gameRunState = "running";
  internals.nativeInitialSetupPending = false;
  const seats = [openSeat(0, true), openSeat(1, true)];
  for (const [playerId, seat] of seats.entries()) {
    await startSeat(seat, playerId, internals.nativeBridge.attachClient(seat.adapter));
  }
  await drainMicrotasks();
  host.onEvent((event) => {
    if (event.type === "stateChanged") void processRemoteUpdate(event.snapshot, event.events, event.logEntries);
  });
  return tableFor(host, seats);
}

function logEntry(text: string): GameLogEntry {
  return { seq: 0, turn: 1, phase: "PreCombatMain", category: "Debug", segments: [{ type: "Text", value: text }] };
}

const cast = (): GameEvent => ({ type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } });
const land = (): GameEvent => ({ type: "LandPlayed", data: { object_id: 9, player_id: 1, from_zone: "Hand" } });
const lifeLoss = (amount: number): GameEvent => ({ type: "LifeChanged", data: { player_id: 1, amount: -amount } });
const CHOICE: GameAction = { type: "ChooseBranch", data: { index: 0 } };

const history = () => useGameStore.getState().eventHistory.map(({ type }) => type);
const log = () => useGameStore.getState().logHistory
  .map(({ segments: [segment] }) => (segment.type === "Text" ? segment.value : "?"));

describe.each([
  { name: "a resumed desktop solo game", open: openResumedSolo, publishesRewindTargets: true },
  { name: "a desktop P2P host", open: openDesktopHost, publishesRewindTargets: false },
])("own action echo in $name", ({ open, publishesRewindTargets }) => {
  let table: Table;
  let playSfx: MockInstance<typeof audioManager.playSfx>;
  let playStinger: MockInstance<typeof audioManager.playStinger>;
  const preferences = usePreferencesStore.getState();

  beforeEach(async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    playStinger = vi.spyOn(audioManager, "playStinger").mockImplementation(() => {});
    table = await open();
    await settle();
    useGameStore.setState({
      gameMode: "online", gameState: buildGameState(), adapter: table.adapter, eventHistory: [], logHistory: [], nextLogSeq: 0,
    });
  });

  afterEach(() => {
    abandonPendingDispatches();
    vi.restoreAllMocks();
    useGameStore.getState().reset();
    usePreferencesStore.setState(preferences);
  });

  const sounds = () => playSfx.mock.calls.map(([type]) => type as string);
  const castSounds = () => sounds().filter((type) => type === "SpellCast");
  const recorded = () => ({ sounds: sounds(), history: history(), log: log() });

  /** Submits an action and waits until it is on the wire. The reply is still owed. */
  async function submit(action: GameAction = CHOICE) {
    const before = table.sent();
    const settled = dispatchAction(action, 0);
    await vi.waitFor(() => expect(table.sent()).toBe(before + 1));
    return { settled, command: before };
  }

  /** Fills the animated backlog behind the pending reply, so the next update merges. */
  async function queueFourUpdates() {
    for (let revision = 2; revision < 6; revision++) {
      table.deliver({ revision, events: [lifeLoss(revision)], log: [`opp${revision}`] });
    }
    await settle();
  }

  it("records and sounds a lone echo once, and commits its board", async () => {
    const { settled, command } = await submit();
    table.deliver({ revision: 2, events: [cast()], log: ["mine"], answers: command });
    await settled;
    await settle();

    expect(recorded()).toEqual({ sounds: ["SpellCast"], history: ["SpellCast"], log: ["mine"] });
    expect(useGameStore.getState().gameState).toBe((await table.adapter.getSnapshot()).state);
  });

  it("records an echo and the update behind it once each", async () => {
    const { settled, command } = await submit();
    table.deliver({ revision: 2, events: [cast()], log: ["mine"], answers: command });
    table.deliver({ revision: 3, events: [land()], log: ["opp"] });
    await settled;
    await settle();

    expect(recorded()).toEqual({
      sounds: ["SpellCast", "LandPlayed"], history: ["SpellCast", "LandPlayed"], log: ["mine", "opp"],
    });
  });

  it("records and sounds an echo merged into a full backlog once", async () => {
    const { settled, command } = await submit();
    await queueFourUpdates();
    table.deliver({ revision: 6, events: [cast()], log: ["mine"], answers: command });
    await settled;
    await settle();

    expect(castSounds()).toEqual(["SpellCast"]);
    // Order is deliberately not asserted: the reply commits before the four updates
    // that preceded it, because a local commit does not wait for the queue.
    expect(history().toSorted()).toEqual([...Array(4).fill("LifeChanged"), "SpellCast"]);
    expect(log().toSorted()).toEqual(["mine", "opp2", "opp3", "opp4", "opp5"]);
  });

  it("keeps separate actions whose events are equal", async () => {
    for (const revision of [2, 3]) {
      const { settled, command } = await submit();
      table.deliver({ revision, events: [cast()], log: ["same"], answers: command });
      await settled;
      await settle();
    }
    table.deliver({ revision: 4, events: [cast()], log: ["same"] });
    await settle();

    expect(recorded()).toEqual({
      sounds: Array(3).fill("SpellCast"), history: Array(3).fill("SpellCast"), log: Array(3).fill("same"),
    });
  });

  it("records an abandoned action from its echo", async () => {
    const { settled, command } = await submit();
    abandonPendingDispatches();
    table.deliver({ revision: 2, events: [cast()], log: ["mine"], answers: command });
    await settled;
    await settle();

    expect({ history: history(), log: log() }).toEqual({ history: ["SpellCast"], log: ["mine"] });
  });

  it("records an action submitted outside dispatch from its echo", async () => {
    const settled = table.adapter.submitAction(CHOICE, 0);
    await vi.waitFor(() => expect(table.sent()).toBe(1));
    table.deliver({ revision: 2, events: [cast()], log: ["mine"], answers: 0 });
    await settled;
    await settle();

    expect(recorded()).toEqual({ sounds: ["SpellCast"], history: ["SpellCast"], log: ["mine"] });
  });

  it("plays one stinger for an own action that ends the game", async () => {
    const { settled, command } = await submit();
    table.deliver({ revision: 2, events: [{ type: "GameOver", data: { winner: 0 } }], log: ["over"], answers: command });
    await settled;
    await settle();

    expect(playStinger).toHaveBeenCalledTimes(1);
  });

  it("records a saying whose echo commits before its reply once", async () => {
    const branch = await submit();
    // A saying does not wait for the dispatch mutex the branch holds.
    const saying = await submit({
      type: "SayPhrase", data: { payment: 7, seq: 1, at_ms: 1, report: "Saying" },
    } as GameAction);
    table.deliver({ revision: 2, events: [land()], log: ["branch"], answers: branch.command });
    await branch.settled;
    await settle();
    table.deliver({ revision: 3, events: [cast()], log: ["said"], answers: saying.command });
    await saying.settled;
    await settle();

    // Only the saying: the branch before it is an ordinary echo.
    expect(history().filter((type) => type === "SpellCast")).toHaveLength(1);
    expect(log().filter((text) => text === "said")).toHaveLength(1);
  });

  it("records a priority pass sent through the engine's offer once", async () => {
    const gameState = buildGameState({
      waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }), priority_player: 0, derived: buildPassOffer(),
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    const submitInteraction = vi.spyOn(table.adapter, "submitInteraction");
    const { settled, command } = await submit({ type: "PassPriority" });
    expect(submitInteraction).toHaveBeenCalledTimes(1);
    table.deliver({ revision: 2, events: [cast()], log: ["mine"], answers: command });
    await settled;
    await settle();

    expect(recorded()).toEqual({ sounds: ["SpellCast"], history: ["SpellCast"], log: ["mine"] });
  });

  it("records the log line of an eventless reply once", async () => {
    const { settled, command } = await submit({ type: "FreeCastWindowChoice", data: {} });
    table.deliver({ revision: 2, events: [], log: ["declined"], answers: command });
    await settled;
    await settle();

    expect({ history: history(), log: log() }).toEqual({ history: [], log: ["declined"] });
  });

  it("still publishes the echo's board and rewind targets", async () => {
    const waitingFor = buildPriorityWaitingFor({ data: { player: 1 } });
    const rewindTargets = [{ turn_number: 1, active_player: 0 }];
    const { settled, command } = await submit();
    table.deliver({
      revision: 2, events: [cast()], log: ["mine"], answers: command,
      data: { state: buildGameState({ waiting_for: waitingFor }), rewind_targets: rewindTargets },
    });
    await settled;
    await settle();

    expect(useGameStore.getState().waitingFor).toEqual(waitingFor);
    // The P2P host's updates carry no rewind targets.
    expect(useGameStore.getState().rewindTargets).toEqual(publishesRewindTargets ? rewindTargets : []);
  });

  it("sounds a merged echo whose reply was presented silently in a hidden tab", async () => {
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    const { settled, command } = await submit();
    await queueFourUpdates();

    // The echo is queued while the tab is visible, before the reply reads its board.
    const getSnapshot = table.adapter.getSnapshot.bind(table.adapter);
    vi.spyOn(table.adapter, "getSnapshot").mockImplementationOnce(async () => {
      const snapshot = await getSnapshot();
      await drainMicrotasks();
      hidden.mockReturnValue(true);
      return snapshot;
    });
    let soundsAtOwnCommit: string[] | undefined;
    const unsubscribe = useGameStore.subscribe(({ eventHistory }) => {
      if (soundsAtOwnCommit || !eventHistory.some(({ type }) => type === "SpellCast")) return;
      soundsAtOwnCommit = castSounds();
      hidden.mockReturnValue(false);
    });
    table.deliver({ revision: 6, events: [cast()], log: ["mine"], answers: command });
    await settled;
    await settle();
    unsubscribe();

    expect(soundsAtOwnCommit).toEqual([]);
    expect(castSounds()).toEqual(["SpellCast"]);
  });
});
