import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import init, {
  clear_game_state,
  export_game_state_json,
  initialize_game,
  submit_action,
} from "@wasm/engine";

import type { GameAction, GameState, PlayerId, TrustedGameStateEnvelope } from "../../../adapter/types.ts";
import { WasmAdapter } from "../../../adapter/wasm-adapter.ts";
import { formatMetadata } from "../../../data/formatRegistry.ts";
import { abandonPendingDispatches } from "../../../game/dispatch.ts";
import { getCanActForWaitingState, waitingPlayer } from "../../../hooks/usePlayerId.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { readIntegrationCards } from "../../../test/helpers/integrationCards.ts";
import { stateDisplayFor } from "../../../viewmodel/stateDisplay.ts";
import { PlayerHand } from "../PlayerHand.tsx";

/*
 * CR 805.5a: a player may cast a spell, activate an ability, or take a special
 * action when their team has priority. In Two-Headed Giant the representative
 * passes and the window rotates to their teammate; the engine still lets the
 * representative cast while the team holds priority, and the rendered hand has
 * to let them click it. Real compiled engine, real adapter, real `PlayerHand`.
 *
 * Integration lane: needs `./scripts/build-wasm.sh wasm-dev` first, then
 * `pnpm exec vitest run --config vitest.integration.config.ts <this file>`.
 */

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

const pass: GameAction = { type: "PassPriority" };
const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
const REPRESENTATIVE: PlayerId = 0;

let adapter: WasmAdapter;

function engineState(): GameState {
  return (JSON.parse(export_game_state_json()) as { state: GameState }).state;
}

function apply(actor: PlayerId, action: GameAction): void {
  const outcome = submit_action(actor, action);
  if (outcome.status !== "applied") throw new Error(JSON.stringify({ actor, action, outcome }));
}

function waitingSeat(state: GameState): PlayerId {
  const seat = waitingPlayer(state.waiting_for);
  if (seat === null) throw new Error(`no seat in ${state.waiting_for.type}`);
  return seat;
}

const objectNamed = (state: GameState, seat: PlayerId, name: string) =>
  state.players[seat].hand.find((id) => state.objects[id].name === name);

/** A Two-Headed Giant game where the representative holds Mountain and Lightning Bolt. */
function startTwoHeadedGiant(): void {
  const deck = { main_deck: [...Array<string>(20).fill("Lightning Bolt"), ...Array<string>(40).fill("Mountain")] };
  const config = formatMetadata("TwoHeadedGiant")!.default_config;
  for (let seed = 1; seed <= 200; seed++) {
    initialize_game(
      { player: deck, opponent: deck, ai_decks: [deck, deck] }, seed, config, null, 4, REPRESENTATIVE,
    );
    const state = engineState();
    if (objectNamed(state, REPRESENTATIVE, "Lightning Bolt") !== undefined
      && objectNamed(state, REPRESENTATIVE, "Mountain") !== undefined) return;
  }
  throw new Error("No 2HG opening gave the representative a Mountain and a Bolt");
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  const cards = JSON.stringify(Object.fromEntries(
    ["mountain", "lightning bolt"].map((name) => [name, faces[name]]),
  ));
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
}, 120_000);

afterEach(() => {
  cleanup();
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

describe("PlayerHand in a Two-Headed Giant team window", () => {
  it("lets the representative cast Lightning Bolt after the prompt rotated to their teammate", async () => {
    startTwoHeadedGiant();
    // Keep every opening hand, then pass to the representative's first main phase.
    for (let step = 0; step < 40; step++) {
      const state = engineState();
      if (state.waiting_for.type === "MulliganDecision") {
        apply(state.waiting_for.data.pending[0].player, keep);
        continue;
      }
      if (state.waiting_for.type === "Priority" && state.phase === "PreCombatMain"
        && state.active_player === REPRESENTATIVE) break;
      apply(waitingSeat(state), pass);
    }
    let state = engineState();
    expect(state.phase).toBe("PreCombatMain");
    expect(state.waiting_for).toEqual({ type: "Priority", data: { player: REPRESENTATIVE } });
    const mountain = objectNamed(state, REPRESENTATIVE, "Mountain");
    if (mountain === undefined) throw new Error("the representative's Mountain was not in hand");
    apply(REPRESENTATIVE, { type: "PlayLand", data: { object_id: mountain, card_id: state.objects[mountain].card_id } });
    const bolt = engineState().players[REPRESENTATIVE].hand
      .find((id) => engineState().objects[id].name === "Lightning Bolt");
    if (bolt === undefined) throw new Error("the representative's Bolt was not in hand");

    // The representative passes while their teammate still holds team priority:
    // the engine rotates the prompt to the teammate.
    apply(REPRESENTATIVE, pass);
    state = engineState();
    expect(state.waiting_for.type).toBe("Priority");
    const teammate = waitingSeat(state);
    expect(teammate).not.toBe(REPRESENTATIVE);
    expect(state.stack).toHaveLength(0);

    // The local client is the representative, whose engine-issued offers include the Bolt.
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    act(() => {
      useMultiplayerStore.setState({ activePlayerId: REPRESENTATIVE, isSpectator: false });
      useGameStore.setState({ gameMode: "local" });
    });
    const checkpoint = JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
    await expect(useGameStore.getState().resumeGame("team-priority-bolt", adapter, checkpoint)).resolves.toBe("installed");
    expect(useGameStore.getState().waitingFor).toEqual({ type: "Priority", data: { player: teammate } });
    expect(useGameStore.getState().legalActionsByObject[String(bolt)]?.length ?? 0).toBeGreaterThan(0);

    // The production snapshot after the rotation: the display model names the
    // waiting teammate for both viewers, though the representative still holds
    // the submission (CR 805.5a).
    const { gameState, waitingFor } = useGameStore.getState();
    expect(getCanActForWaitingState()).toBe(true);
    for (const perspective of [REPRESENTATIVE, teammate]) {
      const shown = stateDisplayFor({
        gameState, waitingFor, perspective, canActLocal: true, autoPass: null, spectating: false,
      });
      expect(shown.actors).toEqual([teammate]);
      expect(shown.mine).toBe(perspective === teammate);
      expect(shown.light).toEqual(perspective === teammate
        ? { side: "bottom", tone: "emerald" }
        : { side: "top", tone: "rose" });
    }

    const { container } = render(<PlayerHand />);
    const card = container.querySelector(`[data-object-id="${bolt}"]`);
    if (!(card instanceof HTMLElement)) throw new Error("the Bolt is not in the rendered hand");
    fireEvent.click(card);
    fireEvent.doubleClick(card);

    // The engine took the cast: Bolt is on the stack or waiting for its target.
    await vi.waitFor(() => {
      const after = engineState();
      expect(
        after.stack.length > 0 || after.waiting_for.type === "TargetSelection",
        `engine after the click: ${after.waiting_for.type}`,
      ).toBe(true);
    }, { timeout: 15_000 });
  }, 60_000);
});
