import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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
import type { GameAction, GameState, LocalCheckpoint } from "../../adapter/types";
import { UndoButton } from "../../components/board/UndoButton";
import { formatMetadata } from "../../data/formatRegistry";
import { bindLocalGame, claimLocalInstallation, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import i18n from "../../i18n";
import {
  abandonPendingDispatches,
  dispatchAction,
  isDispatchIdle,
  restoreGameState,
} from "../dispatch";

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
  const names = ["lightning bolt", "mountain"];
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
 */
function startAtFirstMain(): number {
  const config = { ...formatMetadata("Limited")!.default_config, starting_life: 3 };
  let state: GameState | undefined;
  for (let seed = 1; seed <= 50; seed += 1) {
    const result = initialize_game(
      { player: { main_deck: DECK }, opponent: { main_deck: DECK } },
      seed,
      config,
      null,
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

it("steps back one reversible tap at a time, from the engine's newest action, and never across a pass", async () => {
  startAtFirstMain();
  advanceToSecondMain();
  await present();
  const [first, second] = untappedMountains(engine());
  await tap(first);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);

  // The second tap is applied in the engine while its play is still
  // presenting: the store's newest checkpoint is the first tap's.
  const parked = dispatchAction(await manaAction(second), 0);
  await vi.advanceTimersByTimeAsync(0);
  expect(engine().objects[second].tapped).toBe(true);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);

  const undo = vi.spyOn(adapter, "undoToCheckpoint");
  await clickUndo();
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
