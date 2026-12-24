import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import init, {
  clear_game_state,
  export_game_state_json,
  initialize_game,
  submit_action,
} from "@wasm/engine";

import type { GameAction, GameState, PlayerId } from "../../../adapter/types.ts";
import { WasmAdapter } from "../../../adapter/wasm-adapter.ts";
import { formatMetadata } from "../../../data/formatRegistry.ts";
import { abandonPendingDispatches } from "../../../game/dispatch.ts";
import { priorityPauseClockKey } from "../../../hooks/useRosePriorityLight.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { readIntegrationCards } from "../../../test/helpers/integrationCards.ts";
import { priorityWaitSeat } from "../../../viewmodel/stateDisplay.ts";

/*
 * Doomskar: "Destroy all creatures.
Foretell {1}{W}{W} (During your turn, you
 * may pay {2} and exile this card from your hand face down. Cast it on a later
 * turn for its foretell cost.)"
 *
 * CR 702.143b + CR 117.3c: foretelling a card is a special action that does not
 * use the stack; the player receives priority afterward. No published state
 * field changes, so the pause clock tells the window apart by the engine's
 * window identity (`derived.priority_window_identity`), which every viewer
 * receives. A hand reorder (CR 402.3) and a preference-only write keep it. Real
 * compiled engine, real adapter, real action sequence, each viewer's own projection.
 *
 * Integration lane: needs `./scripts/build-wasm.sh wasm-dev` first, then
 * `pnpm exec vitest run --config vitest.integration.config.ts <this file>`.
 */

const SEAT: PlayerId = 0;
const pass: GameAction = { type: "PassPriority" };
const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };

let adapter: WasmAdapter;

function engineState(): GameState {
  return (JSON.parse(export_game_state_json()) as { state: GameState }).state;
}

function apply(actor: PlayerId, action: GameAction): void {
  const outcome = submit_action(actor, action);
  if (outcome.status !== "applied") throw new Error(JSON.stringify({ actor, action, outcome }));
}

const inHand = (state: GameState, name: string) =>
  state.players[SEAT].hand.filter((id) => state.objects[id].name === name);

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  const cards = JSON.stringify(Object.fromEntries(
    ["plains", "doomskar"].map((name) => [name, faces[name]]),
  ));
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
}, 120_000);

afterEach(() => {
  abandonPendingDispatches();
  vi.restoreAllMocks();
  useGameStore.setState({ adapter: null });
  useGameStore.getState().reset();
  clear_game_state();
});

afterAll(() => {
  adapter?.dispose();
  vi.unstubAllGlobals();
});

describe("the priority pause clock across a real special action", () => {
  it("restarts after Foretell on both viewers and keeps the elapsed pause through a hand reorder and a preference-only write", async () => {
    const deck = { main_deck: [...Array<string>(30).fill("Doomskar"), ...Array<string>(30).fill("Plains")] };
    let found = false;
    for (let seed = 1; seed <= 300 && !found; seed++) {
      const result = initialize_game(
        { player: deck, opponent: deck, ai_decks: [] }, seed, formatMetadata("Freeform")!.default_config, null, 2, SEAT,
      ) as { error?: boolean; reasons?: string[] };
      if (result?.error) throw new Error(JSON.stringify(result));
      const state = engineState();
      found = inHand(state, "Doomskar").length > 0 && inHand(state, "Plains").length >= 2;
    }
    expect(found, "an opening hand with Doomskar and two Plains").toBe(true);

    // Keep both hands, play a Plains on each of the seat's first two turns, then
    // stand in the seat's second main phase with two untapped Plains.
    let landsPlayed = 0;
    for (let step = 0; step < 200; step++) {
      const state = engineState();
      if (state.waiting_for.type === "MulliganDecision") {
        apply(state.waiting_for.data.pending[0].player, keep);
        continue;
      }
      if (state.waiting_for.type === "DiscardToHandSize") {
        const { player, count, cards } = state.waiting_for.data;
        apply(player, { type: "SelectCards", data: { cards: cards.slice(0, count) } });
        continue;
      }
      if (state.waiting_for.type !== "Priority") throw new Error(`unexpected ${state.waiting_for.type}`);
      const holder = state.waiting_for.data.player;
      if (holder === SEAT && state.phase === "PreCombatMain" && state.active_player === SEAT
        && state.stack.length === 0) {
        if (state.lands_played_this_turn === 0 && inHand(state, "Plains").length > 0) {
          const land = inHand(state, "Plains")[0];
          apply(SEAT, { type: "PlayLand", data: { object_id: land, card_id: state.objects[land].card_id } });
          landsPlayed++;
          continue;
        }
        if (landsPlayed >= 2) break;
      }
      apply(holder, pass);
    }
    const before = engineState();
    expect(landsPlayed).toBe(2);
    expect(before.waiting_for).toEqual({ type: "Priority", data: { player: SEAT } });
    const doomskar = inHand(before, "Doomskar")[0];

    // Each viewer's key comes from that viewer's own projection of the live engine
    // (the per-viewer snapshot the P2P host sends each guest), never from the raw
    // state: the opponent (seat 1) holds no opportunity and sees only `derived`.
    const OPPONENT: PlayerId = 1;
    const keyFor = async (viewer: PlayerId) => {
      const { state } = await adapter.getViewerSnapshot(viewer);
      // The seat the projection says the table waits on, as the running client reads it.
      expect(state.waiting_for).toEqual({ type: "Priority", data: { player: SEAT } });
      return priorityPauseClockKey(priorityWaitSeat(state.waiting_for), 0, state);
    };
    const keys = async () => [await keyFor(SEAT), await keyFor(OPPONENT)];

    const first = await keys();
    // The engine publishes a window identity for both viewers here.
    for (const viewer of [SEAT, OPPONENT]) {
      expect((await adapter.getViewerSnapshot(viewer)).state.derived?.priority_window_identity).not.toBeUndefined();
    }

    // A preference-only write keeps the window for both viewers.
    apply(SEAT, { type: "SetPriorityPassingMode", data: { mode: "FullControl" } });
    expect(await keys()).toEqual(first);

    // CR 402.3: reordering the hand keeps the window for both viewers, though the
    // engine rotates the acting seat's interaction id (its indexed choices move).
    const idBefore = (await adapter.getLegalActionsForViewer(SEAT)).viewerInteraction?.opportunities[0]?.interactionId;
    apply(SEAT, { type: "ReorderHand", data: { order: [...engineState().players[SEAT].hand].reverse() } });
    const idAfter = (await adapter.getLegalActionsForViewer(SEAT)).viewerInteraction?.opportunities[0]?.interactionId;
    expect(idAfter).not.toBe(idBefore);
    expect(await keys()).toEqual(first);

    // CR 702.143b: the Foretell action pays {2}, exiles the card, and returns
    // priority to the same seat (CR 117.3c). Both viewers' keys change.
    apply(SEAT, { type: "Foretell", data: { object_id: doomskar, card_id: before.objects[doomskar].card_id } });
    const after = engineState();
    expect(after.waiting_for).toEqual({ type: "Priority", data: { player: SEAT } });
    expect(after.stack).toHaveLength(0);
    expect(after.turn_number).toBe(before.turn_number);
    expect(after.phase).toBe(before.phase);
    const second = await keys();
    expect(second[0]).not.toBe(first[0]);
    expect(second[1]).not.toBe(first[1]);
  }, 120_000);
});
