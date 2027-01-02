import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { act as reactAct, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import init, {
  clear_game_state,
  clear_replay_playback,
  export_game_state_json,
  export_replay_log,
  has_replay_recording,
  initialize_game,
  load_replay_for_playback,
  replay_seek_js,
  submit_action,
} from "@wasm/engine";

import { WasmAdapter } from "../../adapter/wasm-adapter";
import type {
  GameAction,
  GameState,
  LocalCheckpoint,
  LocalMutationResult,
  LoopDetectionMode,
  TrustedGameStateEnvelope,
  PersistedGameState,
} from "../../adapter/types";
import { AdapterErrorCode } from "../../adapter/types";
import { UndoButton } from "../../components/board/UndoButton";
import { formatMetadata } from "../../data/formatRegistry";
import { loadGameStrict } from "../../services/gamePersistence";
import { bindLocalGame, claimLocalInstallation, getLocalGameBinding, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { selectPriorityMode, useEffectivePriorityPassingMode } from "../../stores/effectivePriorityPassingMode";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import i18n from "../../i18n";
import {
  abandonPendingDispatches,
  dispatchAction,
  dispatchActionWithOutcome,
  isDispatchIdle,
  restoreGameState,
} from "../dispatch";
import { attemptStateRehydrate } from "../engineRecovery";

/**
 * The draft-match resume test hosts a pod and its match with no network: the pod
 * and the room are stand-ins, and the match adapter is this file's real engine.
 */
const draftMatch = vi.hoisted(() => ({
  adapter: null as unknown,
  podEvents: null as ((event: unknown) => void) | null,
}));
vi.mock("../../adapter/p2p-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/p2p-adapter")>()),
  P2PHostAdapter: vi.fn(function () { return draftMatch.adapter; }),
}));
vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  hostRoom: vi.fn(async () => ({
    roomCode: "MATCH", peer: { id: "host" }, onGuestConnected: vi.fn(), destroy: vi.fn(),
  })),
}));
vi.mock("../../adapter/draftPodHostAdapter", () => ({
  UnreadableSavedDraftError: class UnreadableSavedDraftError extends Error {},
  DraftPodHostAdapter: vi.fn(function () {
    return {
      onEvent: (handler: (event: unknown) => void) => { draftMatch.podEvents = handler; return () => {}; },
      initialize: async (
        config: { preferredRoomCode?: string },
        installation: {
          enter(): Promise<() => void>;
          isPreparingCurrent(): boolean;
          prepare(pub: { roomCode: string; status: string; view: null; workspaceState: null }): {
            locator: null;
            commit(): () => void;
          };
          isPublishedCurrent(locator: null): boolean;
        },
      ) => {
        const release = await installation.enter();
        try {
          if (!installation.isPreparingCurrent()) throw new Error("superseded");
          const prepared = installation.prepare({
            roomCode: config.preferredRoomCode ?? "MATCH",
            status: "lobby",
            view: null,
            workspaceState: null,
          });
          if (!installation.isPublishedCurrent(prepared.locator)) throw new Error("superseded");
          prepared.commit()();
        } finally {
          release();
        }
      },
      dispose: async () => {},
      updateWorkspace: async () => {},
      roomCode: null,
    };
  }),
}));
vi.mock("../../services/deckSubmission", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/deckSubmission")>()),
  submitDeckList: vi.fn(async (deck: unknown) => deck),
}));
vi.mock("../controllers/gameLoopController", () => ({
  createGameLoopController: () => ({ start: vi.fn(), stop: vi.fn(), dispose: vi.fn() }),
}));

/**
 * Ordinary Undo against the real engine, through the store, the dispatch
 * pipeline and the `WasmAdapter`. The adapter runs its main-thread fallback
 * (happy-dom has no module Worker): the same `undo_to_checkpoint` and
 * `submit_action` exports the worker calls, in the same call order.
 */

const AI_SEAT = 1;
/** A 40-card Limited deck: every card a Lightning Bolt or a Mountain. */
const DECK = [...Array<string>(20).fill("Lightning Bolt"), ...Array<string>(20).fill("Mountain")];

let adapter: WasmAdapter;

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  const names = ["lightning bolt", "mountain", "spike feeder", "archangel of thune"];
  const cards = JSON.stringify(Object.fromEntries(names.map((name) => [name, faces[name]])));
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
}, 300_000);

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  // `reset` disposes the store's adapter, which every test here shares.
  useGameStore.setState({ adapter: null });
  useGameStore.getState().reset();
  vi.restoreAllMocks();
  vi.useRealTimers();
  clear_replay_playback();
});

afterAll(() => {
  adapter?.dispose();
  clear_game_state();
  vi.unstubAllGlobals();
});

function act(action: GameAction, actor: number) {
  expect(submit_action(actor, action).status, action.type).toBe("applied");
}

/** The engine's installed game, whatever the store presents. */
function engine(): GameState {
  return (JSON.parse(export_game_state_json()) as { state: GameState }).state;
}

function cardInHand(state: GameState, name: string, player = 0): number | undefined {
  return state.players[player].hand.find((id) => state.objects[id].name === name);
}

/**
 * A Limited duel at 3 life, P0 on the play holding Lightning Bolt with a
 * Mountain played, at P0's priority in its first main phase with the stack
 * empty. Returns the Bolt.
 *
 * Setup calls `submit_action`, the export the adapter's `submitAction` calls
 * too, and never a Debug action, so the replay recording `initialize_game`
 * starts records every move of the game.
 *
 * `loopDetection` opts the match into the live combo detector (CR 733.2a), which
 * a real loop offer needs.
 */
function startAtFirstMain(loopDetection?: LoopDetectionMode): number {
  const config = { ...formatMetadata("Limited")!.default_config, starting_life: 3 };
  const matchConfig = loopDetection ? { match_type: "Bo1", loop_detection: loopDetection } : null;
  let state: GameState | undefined;
  for (let seed = 1; seed <= 50; seed += 1) {
    const result = initialize_game(
      { player: { main_deck: DECK }, opponent: { main_deck: DECK } },
      seed,
      config,
      matchConfig,
      2,
      0,
    ) as { error?: boolean; reasons?: string[] };
    expect(result.error, result.reasons?.join("; ")).toBeFalsy();
    const dealt = engine();
    if ([0, AI_SEAT].every((player) => cardInHand(dealt, "Lightning Bolt", player) !== undefined
      && cardInHand(dealt, "Mountain", player) !== undefined)) {
      state = dealt;
      break;
    }
  }
  if (!state) throw new Error("No seed in 1..=50 dealt each player a Lightning Bolt and a Mountain");

  while (state.waiting_for.type === "MulliganDecision") {
    act({ type: "MulliganDecision", data: { choice: { type: "Keep" } } }, state.waiting_for.data.pending[0].player);
    state = engine();
  }
  for (let passes = 0; ; passes += 1) {
    const { waiting_for: waitingFor } = state;
    if (waitingFor.type !== "Priority") throw new Error(`Expected priority, got ${waitingFor.type}`);
    if (waitingFor.data.player === 0 && state.phase === "PreCombatMain" && state.stack.length === 0) break;
    expect(passes, "passes to P0's first main phase").toBeLessThan(8);
    act({ type: "PassPriority" }, waitingFor.data.player);
    state = engine();
  }

  const mountain = cardInHand(state, "Mountain")!;
  act({ type: "PlayLand", data: { object_id: mountain, card_id: state.objects[mountain].card_id } }, 0);
  return cardInHand(state, "Lightning Bolt")!;
}

/** A debug-created permanent, entered through the real ETB pipeline. */
function createPermanent(name: string, owner: number): number {
  const before = new Set(engine().battlefield);
  act({ type: "Debug", data: { type: "CreateCard", data: {
    card_name: name,
    owner,
    zone: "Battlefield",
    run_etb: true,
    nonlegendary: false,
    creation_kind: "Card",
    count: 1,
  } } }, 0);
  const created = engine().battlefield.filter((id) => !before.has(id));
  expect(created, `${name} enters`).toHaveLength(1);
  expect(engine().objects[created[0]].name).toBe(name);
  return created[0];
}

/**
 * Spike Feeder and Archangel of Thune, the board the maintainer named: each
 * repetition removes a +1/+1 counter for 2 life and the Archangel's trigger puts
 * it back. Returns the Feeder.
 */
function createSpikeFeederBoard(owner: number): number {
  const feeder = createPermanent("Spike Feeder", owner);
  createPermanent("Archangel of Thune", owner);
  expect(engine().objects[feeder].counters.P1P1).toBe(2);
  return feeder;
}

/**
 * Drives the Feeder's own life-gain ability until the engine's CR 733.2a detector
 * offers the loop to its controller, as `loop_shortcut_representable_count.rs` does.
 */
function driveSpikeFeederLoop(feeder: number, controller: number): void {
  const opened = engine();
  // "Remove a +1/+1 counter from this creature: You gain 2 life." — the index is
  // the position in the object's serialized abilities.
  const ability = opened.objects[feeder].abilities.findIndex((candidate) =>
    candidate.effect?.type === "GainLife" && candidate.cost?.type === "RemoveCounter");
  expect(ability).toBeGreaterThanOrEqual(0);
  for (let activation = 0; activation < 6; activation += 1) {
    const window = engine().waiting_for;
    if (window.type === "Priority" && window.data.player !== controller) {
      act({ type: "PassPriority" }, window.data.player);
    }
    act({
      type: "ActivateAbility",
      data: { source_id: feeder, ability_index: ability, payment_mode: { type: "Auto" } },
    }, controller);
    for (let pass = 0; pass < 20; pass += 1) {
      const current = engine();
      if (current.waiting_for.type === "LoopShortcut") return;
      if (current.waiting_for.type !== "Priority") {
        throw new Error(`unexpected prompt while driving the loop: ${current.waiting_for.type}`);
      }
      if (current.stack.length === 0) break;
      act({ type: "PassPriority" }, current.waiting_for.data.player);
    }
  }
  throw new Error(`the Spike Feeder loop was never offered: ${JSON.stringify(engine().waiting_for)}`);
}

/**
 * From P0's first main phase, pass every priority (discarding to hand size
 * when asked) until P0's next main phase, and play a second Mountain there.
 * P0 holds priority with two untapped Mountains and an empty stack.
 */
function advanceToSecondMain(): void {
  let state = engine();
  const turn = state.turn_number;
  for (let actions = 0; ; actions += 1) {
    expect(actions, "actions to P0's second main phase").toBeLessThan(40);
    const { waiting_for: waitingFor } = state;
    if (waitingFor.type === "Priority" && waitingFor.data.player === 0 && state.active_player === 0 && state.phase === "PreCombatMain"
      && state.stack.length === 0 && state.turn_number > turn) break;
    if (waitingFor.type === "DiscardToHandSize") {
      act({ type: "SelectCards", data: { cards: waitingFor.data.cards.slice(0, waitingFor.data.count) } }, waitingFor.data.player);
    } else if (waitingFor.type === "Priority") {
      act({ type: "PassPriority" }, waitingFor.data.player);
    } else {
      throw new Error(`Unexpected prompt on the way to P0's second turn: ${waitingFor.type}`);
    }
    state = engine();
  }
  const mountain = cardInHand(state, "Mountain");
  if (mountain === undefined) throw new Error("P0 drew no second Mountain");
  act({ type: "PlayLand", data: { object_id: mountain, card_id: state.objects[mountain].card_id } }, 0);
}

function untappedMountains(state: GameState): number[] {
  return state.battlefield.filter((id) => state.objects[id].name === "Mountain"
    && state.objects[id].controller === 0 && !state.objects[id].tapped);
}

/** Present the installed game in a solo AI game's store, bound to the local engine. */
async function present(): Promise<void> {
  vi.useFakeTimers();
  // A real animation window, which is where an in-flight play waits.
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  abandonPendingDispatches();
  claimLocalInstallation(adapter);
  useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [AI_SEAT] });
  const snapshot = await adapter.getSnapshot();
  useGameStore.getState().commitEngineSnapshot(snapshot);
  expect(bindLocalGame(adapter, snapshot.localPosition)).toBeDefined();
}

/** The engine-authored mana activation of `land`, as the board offers it. */
async function manaAction(land: number): Promise<GameAction> {
  const legal = await adapter.getLegalActionsForViewer(0);
  const action = [...legal.actions, ...(legal.legalActionsByObject?.[land] ?? [])].find((candidate) =>
    (candidate.type === "TapLandForMana" || candidate.type === "ActivateManaSource")
    && candidate.data.selection.source.object_id === land);
  if (!action) throw new Error(`No mana activation offered for ${land}`);
  return action;
}

/** Tap `land` for mana through the dispatch pipeline and let its play present. */
async function tap(land: number): Promise<void> {
  const tapped = dispatchAction(await manaAction(land), 0);
  await vi.advanceTimersByTimeAsync(30_000);
  await tapped;
  expect(engine().objects[land].tapped).toBe(true);
}

async function clickUndo(): Promise<void> {
  cleanup();
  render(<UndoButton />);
  fireEvent.click(screen.getByRole("button", { name: /undo/i }));
  await vi.advanceTimersByTimeAsync(30_000);
}

/**
 * From P0's first main phase, pass to P1's first main phase. P1 plays a
 * Mountain and casts Lightning Bolt at P0 ("Lightning Bolt deals 3 damage to
 * any target."), then passes: P0 holds priority over the Bolt with its own
 * Mountain untapped.
 */
function boltAimedAtP0(): void {
  let state = engine();
  for (let passes = 0; !(state.active_player === AI_SEAT && state.phase === "PreCombatMain"
    && state.waiting_for.type === "Priority" && state.waiting_for.data.player === AI_SEAT); passes += 1) {
    expect(passes, "passes to P1's first main phase").toBeLessThan(16);
    const { waiting_for: waitingFor } = state;
    if (waitingFor.type !== "Priority") throw new Error(`Expected priority, got ${waitingFor.type}`);
    act({ type: "PassPriority" }, waitingFor.data.player);
    state = engine();
  }
  const mountain = cardInHand(state, "Mountain", AI_SEAT)!;
  act({ type: "PlayLand", data: { object_id: mountain, card_id: state.objects[mountain].card_id } }, AI_SEAT);
  const bolt = cardInHand(engine(), "Lightning Bolt", AI_SEAT)!;
  act({ type: "CastSpell", data: { object_id: bolt, card_id: engine().objects[bolt].card_id, targets: [] } }, AI_SEAT);
  while (engine().waiting_for.type === "TargetSelection") {
    act({ type: "ChooseTarget", data: { target: { Player: 0 } } }, AI_SEAT);
  }
  expect(engine().stack).toHaveLength(1);
  act({ type: "PassPriority" }, AI_SEAT);
  expect(engine().waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
}

it.each(["undo", "debug"] as const)("preserves the game ended by a lethal Bolt during a %s rewind attempt", async (origin) => {
  startAtFirstMain();
  boltAimedAtP0();
  await present();

  // An ordinary reversible step through the dispatch pipeline: P0 taps its
  // Mountain while holding priority. The ring holds its checkpoint, in the
  // game's live window.
  const [mountain] = untappedMountains(engine());
  await tap(mountain);
  const ring = useGameStore.getState().stateHistory;
  expect(ring).toHaveLength(1);
  expect(ring[0].undoWindow).toBe(useGameStore.getState().localPosition?.undoWindow);

  const undo = vi.spyOn(adapter, "undoToCheckpoint");
  // P0 passes after P1 did, so the Bolt resolves (CR 117.4). CR 120.3a: its 3
  // damage takes P0 from 3 life to 0. CR 704.5a: P0 loses the game. CR 104.2a:
  // P1, the only player left, wins.
  const lethal = dispatchAction({ type: "PassPriority" }, 0);
  await vi.advanceTimersByTimeAsync(0);

  // The engine has ended the game while the store still presents the board
  // before it: the damage is animating and the Undo button is there to press.
  expect(engine().waiting_for).toEqual({ type: "GameOver", data: { winner: AI_SEAT } });
  expect(engine().players[0].life).toBe(0);
  expect(useGameStore.getState().waitingFor).toEqual({ type: "Priority", data: { player: 0 } });
  expect(isDispatchIdle()).toBe(false);
  expect(useGameStore.getState().stateHistory).toBe(ring);

  const rewindCount = useGameStore.getState().rewindCount;
  if (origin === "undo") {
    render(<UndoButton />);
    fireEvent.click(screen.getByRole("button", { name: /undo/i }));
    await vi.advanceTimersByTimeAsync(0);
  } else {
    const language = i18n.language;
    await i18n.changeLanguage("de");
    try {
      await expect(restoreGameState(ring[0], { preserveCheckpoints: true }))
        .resolves.toBe("Dieser Speicherpunkt gehört nicht zum aktuellen Spiel.");
    } finally {
      await i18n.changeLanguage(language);
    }
  }
  expect(undo).toHaveBeenCalledOnce();
  await expect(undo.mock.results[0].value).resolves.toEqual({ status: "gameEnded" });
  expect(useGameStore.getState().stateHistory).toBe(ring);
  expect(useGameStore.getState().rewindCount).toBe(rewindCount);

  // The engine kept the ended game, so the pass that ended it commits.
  await vi.advanceTimersByTimeAsync(30_000);
  await lethal;
  expect(isDispatchIdle()).toBe(true);
  const store = useGameStore.getState();
  expect(store.waitingFor).toEqual({ type: "GameOver", data: { winner: AI_SEAT } });
  expect(store.stateHistory).toHaveLength(0);
  expect(store.pendingUndoId).toBeNull();
  expect(store.eventHistory.filter((event) => event.type === "GameOver")).toHaveLength(1);
  expect(store.logHistory.length).toBeGreaterThan(0);

  // The recording still holds the game, its last action the pass that ended it.
  expect(has_replay_recording()).toBe(true);
  const json = export_replay_log();
  const log = JSON.parse(json) as { actions: { actor: number; action: GameAction }[] };
  expect(log.actions.at(-1)).toMatchObject({ actor: 0, action: { type: "PassPriority" } });
  const recorded = load_replay_for_playback(json);
  expect(recorded).toBe(log.actions.length);
  const ended = (replay_seek_js(recorded) as { state: GameState }).state;
  expect(ended.waiting_for).toEqual({ type: "GameOver", data: { winner: AI_SEAT } });
  const beforeLethal = (replay_seek_js(recorded - 1) as { state: GameState }).state;
  expect(beforeLethal.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
  expect(beforeLethal.stack).toHaveLength(1);
}, 60_000);

it("types the engine's refusal of an earlier version's save, and no other restore failure", async () => {
  startAtFirstMain();
  const installed = export_game_state_json();
  const older = JSON.parse(installed) as TrustedGameStateEnvelope;
  // Earlier versions saved one total for the previous turn, without saying who cast the spells.
  Object.assign(older.state, { spells_cast_last_turn: 1 });
  await expect(adapter.restoreState(older)).rejects.toMatchObject({
    code: AdapterErrorCode.RESTORE_INCOMPATIBLE,
    message: expect.stringContaining("restore a save taken after a turn in which no spell was cast"),
  });

  const damaged = JSON.parse(installed) as TrustedGameStateEnvelope;
  Object.assign(damaged.state, { phase: "NoSuchPhase" });
  await expect(adapter.restoreState(damaged)).rejects.toEqual(expect.stringContaining("NoSuchPhase"));
  expect(export_game_state_json()).toBe(installed);
}, 60_000);

it("steps back one reversible tap at a time, from the engine's newest action, and never across a pass", async () => {
  startAtFirstMain();
  advanceToSecondMain();
  await present();
  const [first, second] = untappedMountains(engine());
  await tap(first);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);

  // The second tap is applied in the real WASM engine while its receipt has
  // not yet published to the store: the store's newest checkpoint is still the
  // first tap's, so Undo must step back from the engine's newer receipt.
  const physicalMutate = adapter.mutateLocal!.bind(adapter);
  const secondApplied = Promise.withResolvers<void>();
  const releaseSecond = Promise.withResolvers<void>();
  vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const receipt = await physicalMutate(request, admission);
    secondApplied.resolve();
    await releaseSecond.promise;
    return receipt;
  });
  const parked = dispatchAction(await manaAction(second), 0);
  await secondApplied.promise;
  expect(engine().objects[second].tapped).toBe(true);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);

  const undo = vi.spyOn(adapter, "undoToCheckpoint");
  const undoing = clickUndo();
  await vi.advanceTimersByTimeAsync(0);
  releaseSecond.resolve();
  await undoing;
  await parked;
  await expect(undo.mock.results[0].value).resolves.toEqual({ status: "restored" });
  expect(engine().objects[second].tapped, "the newest tap is stepped back").toBe(false);
  expect(engine().objects[first].tapped, "the earlier tap is kept").toBe(true);
  expect(useGameStore.getState().gameState?.objects[first].tapped).toBe(true);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);

  await clickUndo();
  await expect(undo.mock.results[1].value).resolves.toEqual({ status: "restored" });
  expect(engine().objects[first].tapped).toBe(false);
  expect(useGameStore.getState().stateHistory).toEqual([]);

  // A pass closes the window: the tap before it cannot be stepped back.
  await tap(first);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);
  const pass = dispatchAction({ type: "PassPriority" }, 0);
  await vi.advanceTimersByTimeAsync(30_000);
  await pass;
  expect(engine().waiting_for).toEqual({ type: "Priority", data: { player: AI_SEAT } });
  expect(useGameStore.getState().stateHistory).toEqual([]);
  expect(screen.queryByRole("button", { name: /undo/i })).toBeNull();
}, 60_000);

it("neither records nor reverts a hand rearrangement made after a tap", async () => {
  startAtFirstMain();
  await present();
  const [mountain] = untappedMountains(engine());
  await tap(mountain);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);

  // CR 402.3: P0 rearranges its hand, which is no Undo step.
  const order = [...engine().players[0].hand].reverse();
  const reorder = dispatchAction({ type: "ReorderHand", data: { order } }, 0);
  await vi.advanceTimersByTimeAsync(30_000);
  await reorder;
  expect(engine().players[0].hand).toEqual(order);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);

  await clickUndo();
  expect(engine().objects[mountain].tapped, "the tap is stepped back").toBe(false);
  expect(engine().players[0].hand, "the rearrangement is kept").toEqual(order);
  expect(useGameStore.getState().stateHistory).toEqual([]);
}, 60_000);

it("restores an earlier turn through the debug turn restore, which ordinary Undo cannot reach", async () => {
  startAtFirstMain();
  await present();
  const turnOne = await adapter.captureLocalCheckpoint!();
  if (turnOne?.kind !== "captured" || !turnOne.context.scope) throw new Error("Expected a turn-one checkpoint");
  const checkpoint: LocalCheckpoint = { state: turnOne.state, scope: turnOne.context.scope };
  vi.useRealTimers();
  advanceToSecondMain();
  useGameStore.getState().commitEngineSnapshot(await adapter.getSnapshot());
  expect(engine().turn_number).toBe(3);

  // Ordinary Undo is fenced to the live window, and changes nothing.
  await expect(adapter.undoToCheckpoint(checkpoint)).resolves.toEqual({ status: "windowClosed" });
  expect(engine().turn_number).toBe(3);

  // The debug panel's turn restore is not.
  await expect(restoreGameState(checkpoint, { preserveCheckpoints: true })).resolves.toBeNull();
  expect(engine().turn_number).toBe(1);
  expect(useGameStore.getState().gameState?.turn_number).toBe(1);
}, 60_000);

function defer<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

/**
 * The production recovery path, against the real engine: the engine is lost under
 * a one-shot Auto-pass pick, a recovery installs the trusted save, and the pick is
 * not sent again on the restored board. The player may have picked another mode
 * while the recovery ran, and an older Auto-pass the engine then held would
 * outrank the newer pick.
 *
 * The fault being guarded is the recovery path sending the lost pick again, which
 * the unit test of the `replaysAfterRecovery` predicate alone cannot show: it
 * stays green if the path stops calling the predicate.
 */
it("does not send a lost Auto-pass pick again once recovery restored the engine", async () => {
  startAtFirstMain();
  const checkpoint = JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
  await expect(useGameStore.getState().resumeGame("autopass-recovery-pick", adapter, checkpoint)).resolves.toBe("installed");
  const position = useGameStore.getState().localPosition;
  const scope = position?.scope;
  if (!position || !scope) throw new Error("Expected a playable local checkpoint scope");
  // The checkpoint is the installed game, so it is in the engine's live Undo window.
  useGameStore.setState({
    stateHistory: [{ state: checkpoint, scope, undoWindow: position.undoWindow, logSeq: 0 }],
    turnCheckpoints: [{ state: checkpoint, scope }],
  });
  await waitFor(async () => {
    expect(await loadGameStrict("autopass-recovery-pick")).toMatchObject({
      state: { waiting_for: checkpoint.state.waiting_for },
    });
  });

  const binding = getLocalGameBinding()!;
  const original = adapter.mutateLocal.bind(adapter);
  const heldLoss = defer<LocalMutationResult>();
  const releaseLoss = defer<void>();
  const entered = defer<void>();
  const releaseInstall = defer<void>();
  const mutate = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const result = await original(request, admission);
    heldLoss.resolve(result);
    await releaseLoss.promise;
    return result;
  });
  const resume = adapter.resumeLocalGame.bind(adapter);
  vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async (...args) => {
    entered.resolve();
    await releaseInstall.promise;
    return resume(...args);
  });
  // The pick names the boundary of the board it was made on, read before the engine is lost.
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  clear_game_state();
  const first = dispatchActionWithOutcome({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  try {
    expect(await heldLoss.promise).toMatchObject({ kind: "notApplied", disposition: "lost" });
    const installing = attemptStateRehydrate(binding);
    await entered.promise;
    releaseLoss.resolve();
    releaseInstall.resolve();
    expect((await installing).kind).toBe("installed");
    await first;
    await waitFor(() => expect(isDispatchIdle()).toBe(true));
    // The pick went to the engine once, and not again on the restored board.
    expect(mutate).toHaveBeenCalledOnce();
    expect(engine().priority_passing_modes?.[0]).not.toBe("AutoPass");
  } finally {
    releaseLoss.resolve();
    releaseInstall.resolve();
    await first;
  }
}, 60_000);

/**
 * F1 (maintainer review 3): one Normal selection settles the engine and the chip
 * on Normal after a REAL checkpoint recovery. The pick is lost with the engine,
 * the recovery installs a trusted save that still holds the Auto-pass the pick
 * was leaving, and only the preference sync's retry (`remakeUnmetExit`) can make
 * the exit good. Delete that retry and the engine and the chip both stay on
 * Auto-pass.
 */
it("settles one Normal pick on Normal after a real recovery restores the Auto-pass it left", async () => {
  usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
  startAtFirstMain();
  // The save holds a live Auto-pass: the recovery gives it back.
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  act({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  const checkpoint = JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
  expect(checkpoint.state.priority_passing_modes?.[0]).toBe("AutoPass");
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
  await expect(useGameStore.getState().resumeGame("autopass-normal-recovery", adapter, checkpoint)).resolves.toBe("installed");
  const position = useGameStore.getState().localPosition;
  const scope = position?.scope;
  if (!position || !scope) throw new Error("Expected a playable local checkpoint scope");
  // The checkpoint is the installed game, so it is in the engine's live Undo window.
  useGameStore.setState({
    stateHistory: [{ state: checkpoint, scope, undoWindow: position.undoWindow, logSeq: 0 }],
    turnCheckpoints: [{ state: checkpoint, scope }],
  });
  await waitFor(async () => {
    expect(await loadGameStrict("autopass-normal-recovery")).toMatchObject({
      state: { waiting_for: checkpoint.state.waiting_for },
    });
  });

  // The real hook is what makes the lost exit good, so nothing else sends a mode.
  renderHook(() => useGameplayPreferencesSync());
  const chip = renderHook(() => useEffectivePriorityPassingMode());
  await waitFor(() => expect(isDispatchIdle()).toBe(true));

  const binding = getLocalGameBinding()!;
  const original = adapter.mutateLocal.bind(adapter);
  const heldLoss = defer<LocalMutationResult>();
  const releaseLoss = defer<void>();
  const entered = defer<void>();
  const releaseInstall = defer<void>();
  vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const result = await original(request, admission);
    heldLoss.resolve(result);
    await releaseLoss.promise;
    return result;
  });
  const resume = adapter.resumeLocalGame.bind(adapter);
  vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async (...args) => {
    entered.resolve();
    await releaseInstall.promise;
    return resume(...args);
  });

  // The engine is lost under the one Normal selection the player makes.
  clear_game_state();
  try {
    reactAct(() => selectPriorityMode("Standard"));
    expect(await heldLoss.promise).toMatchObject({ kind: "notApplied", disposition: "lost" });
    const installing = attemptStateRehydrate(binding);
    await entered.promise;
    releaseLoss.resolve();
    releaseInstall.resolve();
    const recovered = await installing;
    if (recovered.kind !== "installed") throw new Error(`Expected an installed recovery, got ${recovered.kind}`);
    // The restored board holds the Auto-pass the pick was leaving.
    expect(recovered.snapshot.state.priority_passing_modes?.[0]).toBe("AutoPass");

    // No second click: the sync makes the exit good once the restored board is live.
    await waitFor(() => expect(engine().priority_passing_modes?.[0]).toBeUndefined());
    await waitFor(() => expect(isDispatchIdle()).toBe(true));
    // The retry's own dispatch publishes the board: engine and chip both read Normal.
    await waitFor(() => expect(chip.result.current).toBe("Standard"));
    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBeUndefined();
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  } finally {
    releaseLoss.resolve();
    releaseInstall.resolve();
  }
}, 60_000);

/**
 * The same one Normal selection, handed off while the board still looks free; the
 * Feeder/Archangel loop then opens the engine's own CR 733.2a offer before the
 * write reaches it, and the engine takes the write while the offer is open.
 */
it("takes one Normal pick that reaches the engine while the real offer is open", async () => {
  usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
  startAtFirstMain({ type: "Interactive" });
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  act({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  expect(engine().priority_passing_modes?.[0]).toBe("AutoPass");
  // The loop is the opponent's: a seat on Auto-pass cannot drive one of its own.
  const feeder = createSpikeFeederBoard(1);

  // Present the free board at P0's priority. The wire-authority mode keeps the
  // engine, the dispatch and the hook real; only the transport path differs.
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  abandonPendingDispatches();
  useGameStore.setState({ adapter, gameMode: "native-ai" });
  const presented = await adapter.getSnapshot();
  expect(presented.state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
  expect(useGameStore.getState().commitEngineSnapshot(presented)).toBe(true);
  expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");

  renderHook(() => useGameplayPreferencesSync());
  await waitFor(() => expect(isDispatchIdle()).toBe(true));
  // The board's Auto-pass is the player's; nothing was sent over it.
  expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");

  // The pick hands off while the store still shows the free board: hold it in the
  // adapter, then let the engine open the offer before the write reaches it.
  const original = adapter.submitAction.bind(adapter);
  const entered = defer<void>();
  const release = defer<void>();
  let heldAction: GameAction | undefined;
  let refusal: unknown;
  vi.spyOn(adapter, "submitAction").mockImplementationOnce(async (action, actor) => {
    heldAction = action;
    entered.resolve();
    await release.promise;
    try {
      return await original(action, actor);
    } catch (error) {
      refusal = error;
      throw error;
    }
  });
  const chip = renderHook(() => useEffectivePriorityPassingMode());
  try {
    reactAct(() => selectPriorityMode("Standard"));
    await entered.promise;
    expect(heldAction).toEqual({ type: "SetPriorityPassingMode", data: { mode: "Standard" } });

    driveSpikeFeederLoop(feeder, 1);
    const offer = await adapter.getSnapshot();
    expect(offer.state.waiting_for.type).toBe("LoopShortcut");
    // The client learns the offer is open only after the write was handed off.
    reactAct(() => {
      expect(useGameStore.getState().commitEngineSnapshot(offer)).toBe(true);
    });
  } finally {
    // A held write left suspended would wedge the sync for the tests that follow.
    release.resolve();
  }

  await waitFor(() => expect(isDispatchIdle()).toBe(true));
  expect(useGameStore.getState().priorityModeRequest).toBeNull();
  expect(refusal).toBeUndefined();
  expect(engine().waiting_for.type).toBe("LoopShortcut");
  expect(engine().priority_passing_modes?.[0]).toBeUndefined();
  await waitFor(() => expect(chip.result.current).toBe("Standard"));
}, 60_000);

/**
 * F2 (maintainer review 3): a duel saved on Auto-pass over Full Control and
 * resumed after Normal was chosen elsewhere gives back Full Control at its next
 * turn, and the engine and the chip say so at the first decision after it.
 */
it("resumes a saved Auto-pass with the mode it gives back", async () => {
  usePreferencesStore.setState({ priorityPassingMode: "FullControl", phaseStops: [] });
  startAtFirstMain();
  act({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }, 0);
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  act({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  const saved = JSON.parse(export_game_state_json()) as PersistedGameState;

  // Another duel: the player chooses Normal there. Then this one is resumed.
  usePreferencesStore.setState({ priorityPassingMode: "Standard", animationSpeedMultiplier: 0 });
  clear_game_state();
  // As above, the wire-authority mode: the other seat is driven on the engine and
  // its board committed directly.
  useGameStore.setState({ gameMode: "native-ai" });
  await useGameStore.getState().resumeGame("autopass-resume", adapter, saved);
  expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");
  renderHook(() => useGameplayPreferencesSync());
  const chip = renderHook(() => useEffectivePriorityPassingMode());

  // Play on to the turn that ends the Auto-pass.
  for (let step = 0; step < 200 && engine().priority_passing_modes?.[0] === "AutoPass"; step += 1) {
    const window = engine().waiting_for;
    if (window.type === "Priority") act({ type: "PassPriority" }, window.data.player);
    else if (window.type === "DiscardToHandSize") {
      const cards = window.data.cards.slice(0, window.data.count);
      act({ type: "SelectCards", data: { cards } }, window.data.player);
    } else throw new Error(`unexpected prompt on the way to the next turn: ${window.type}`);
  }
  expect(engine().priority_passing_modes?.[0]).toBe("FullControl");
  const expired = await adapter.getSnapshot();
  reactAct(() => {
    expect(useGameStore.getState().commitEngineSnapshot(expired)).toBe(true);
  });
  await waitFor(() => expect(isDispatchIdle()).toBe(true));

  expect(engine().priority_passing_modes?.[0]).toBe("FullControl");
  expect(chip.result.current).toBe("FullControl");
}, 60_000);

/** The pairing of a reserved Bo1 room that this seat hosts. */
function hostedDraftPairing() {
  const matchId = "r1-t0";
  const binding = {
    podId: "autopass-pod", matchId, round: 1, sessionKey: crypto.randomUUID(),
    lease: crypto.randomUUID(), nonce: crypto.randomUUID(), revision: 0, matchAuthoritySeat: 0,
  };
  const deck = { main_deck: DECK, sideboard: [], commander: [] };
  return {
    type: "HumanHost" as const, matchId, round: 1, localSeat: 0, opponentSeat: 1,
    matchRoomCode: "MATCH", matchHostPeerId: "phase2-MATCH", opponentName: "Opponent",
    matchConfig: { match_type: "Bo1" as const }, binding,
    deckPayload: { player: deck, opponent: deck, ai_decks: [] },
    roomAdmission: {
      binding: {
        route: "OrdinaryLimited" as const, match: binding, roomCode: "MATCH",
        lifetime: crypto.randomUUID(), minimumDeckSize: 40,
        hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
        gameToPod: [0, 1] as [number, number],
        podToGame: { 0: 0 as const, 1: 1 as const },
      },
      guestVerifier: crypto.randomUUID(),
      registrations: [null, null] as [null, null],
    },
  };
}

/**
 * F2 (maintainer review 4): a draft-pod match saved on Auto-pass over Full
 * Control and resumed by its host after Normal was chosen elsewhere gives back
 * Full Control at its next turn, on the engine and on the chip.
 */
it("resumes a saved draft-match Auto-pass with the mode it gives back", async () => {
  usePreferencesStore.setState({ priorityPassingMode: "FullControl", phaseStops: [] });
  startAtFirstMain();
  act({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }, 0);
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  act({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  const saved = JSON.parse(export_game_state_json()) as PersistedGameState;

  usePreferencesStore.setState({ priorityPassingMode: "Standard", animationSpeedMultiplier: 0 });
  clear_game_state();

  // What the match host does on a resume: it installs the saved board as it
  // initializes and hands the restored transition over once. Everything else is
  // the real engine adapter.
  const hostOnly: Record<string, unknown> = {
    onEvent: () => () => {},
    initialize: () => adapter.restoreState(saved),
    isDraftRoomUnavailable: () => false,
    terminateGame: async () => {},
    dispose: () => {},
  };
  draftMatch.adapter = new Proxy(adapter, {
    get(target, property) {
      if (typeof property === "string" && property in hostOnly) return hostOnly[property];
      const value: unknown = Reflect.get(target, property);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });

  const draft = useMultiplayerDraftStore.getState();
  try {
    await draft.hostDraft({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier", podSize: 8, hostDisplayName: "Host",
      tournamentFormat: "Swiss", podPolicy: "Competitive",
    });
    draftMatch.podEvents!({ type: "matchStart", launch: hostedDraftPairing() });
    expect(await useMultiplayerDraftStore.getState().startMatch()).not.toBeNull();
    expect(useGameStore.getState().gameMode).toBe("draft-match");
    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");
    renderHook(() => useGameplayPreferencesSync());
    const chip = renderHook(() => useEffectivePriorityPassingMode());

    // The other seat's windows are driven on the engine, up to the turn that ends
    // the Auto-pass.
    for (let step = 0; step < 200 && engine().priority_passing_modes?.[0] === "AutoPass"; step += 1) {
      const window = engine().waiting_for;
      if (window.type === "Priority") act({ type: "PassPriority" }, window.data.player);
      else if (window.type === "DiscardToHandSize") {
        const cards = window.data.cards.slice(0, window.data.count);
        act({ type: "SelectCards", data: { cards } }, window.data.player);
      } else throw new Error(`unexpected prompt on the way to the next turn: ${window.type}`);
    }
    expect(engine().priority_passing_modes?.[0]).toBe("FullControl");
    const expired = await adapter.getSnapshot();
    reactAct(() => {
      expect(useGameStore.getState().commitEngineSnapshot(expired)).toBe(true);
    });
    await waitFor(() => expect(isDispatchIdle()).toBe(true));

    expect(engine().priority_passing_modes?.[0]).toBe("FullControl");
    expect(chip.result.current).toBe("FullControl");
  } finally {
    useMultiplayerDraftStore.getState().reset();
    draftMatch.adapter = null;
  }
}, 60_000);
