import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import init, { export_game_state_json, get_filtered_game_state, initialize_game, submit_action, submit_interaction_js } from "@wasm/engine";
import type { ActionResult, GameAction, GameState, TrustedGameStateEnvelope } from "../../adapter/types";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import { ActionButton } from "../../components/board/ActionButton";
import { formatMetadata } from "../../data/formatRegistry";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { abandonPendingDispatches } from "../dispatch";

// Your own last step, in the real engine: the plain pass (Go to Next Turn and Space) beside End turn's turn pass.
const pass: GameAction = { type: "PassPriority" };
const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
const endTurn: GameAction = { type: "SetAutoPass", data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } };

const state = (): GameState => (JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope).state as GameState;
const waitsFor = (player: number) => expect(state().waiting_for).toEqual({ type: "Priority", data: { player } });

function apply(actor: number, action: GameAction): ActionResult {
  const outcome = submit_action(actor, action);
  if (outcome.status !== "applied") throw new Error(JSON.stringify({ actor, action, outcome }));
  return outcome.result as ActionResult;
}

/** What End turn sends on "Fewer stops": the engine's own published submission. */
function endTurnFewerStops(): void {
  const submission = (get_filtered_game_state(0) as GameState).derived?.pass_turn_submission;
  expect(submission).toBeTruthy();
  const outcome = submit_interaction_js(0, submission, undefined);
  if (outcome.status !== "applied") throw new Error(JSON.stringify(outcome));
}

/** Seat 0's End step, with seat 0 to act. Seat 1 can cast Lightning Bolt; seat 0 can answer it only with `counterspell`. */
function reachLastStep({ counterspell }: { counterspell: boolean }): void {
  const deck = { main_deck: Array<string>(60).fill("Forest") };
  const config = { ...formatMetadata("Freeform")!.default_config, allow_debug_actions: true };
  initialize_game({ player: deck, opponent: deck }, 42, config, null, 2, 0);
  apply(0, keep);
  apply(1, keep);
  const passTo = (phase: string) => {
    for (let count = 0; count < 30; count++) {
      const { waiting_for, phase: now } = state();
      if (waiting_for.type !== "Priority") throw new Error(`Expected priority, got ${waiting_for.type}`);
      if (now === phase && waiting_for.data.player === 0) return;
      apply(waiting_for.data.player, pass);
    }
    throw new Error(`Never reached ${phase}`);
  };
  passTo("PreCombatMain");
  // Seven cards at most in hand, so cleanup has no choice and the next pass ends the turn.
  const land = state().players[0].hand[0];
  apply(0, { type: "PlayLand", data: { object_id: land, card_id: state().objects[land].card_id } } as GameAction);
  const create = (card_name: string, owner: number, zone: "Hand" | "Battlefield") => apply(0, {
    type: "Debug", data: { type: "CreateCard", data: {
      card_name, owner, zone, run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1,
    } },
  } as GameAction);
  create("Mountain", 1, "Battlefield");
  create("Lightning Bolt", 1, "Hand");
  if (counterspell) {
    create("Island", 0, "Battlefield");
    create("Island", 0, "Battlefield");
    create("Counterspell", 0, "Hand");
  }
  passTo("End");
  expect((get_filtered_game_state(0) as GameState).derived?.pass_destination).toEqual({ type: "NextTurn" });
}

/** Seat 1 answers the pass with Lightning Bolt and passes priority back. */
function respondWithBolt(): void {
  waitsFor(1);
  const { players, objects } = state();
  const bolt = players[1].hand.find((id) => objects[id].name === "Lightning Bolt")!;
  apply(1, { type: "CastSpell", data: { object_id: bolt, card_id: objects[bolt].card_id, targets: [] } } as GameAction);
  if (state().waiting_for.type === "TargetSelection") apply(1, { type: "ChooseTarget", data: { target: { Player: 0 } } } as GameAction);
  apply(1, pass);
}

const turn = () => ({ active: state().active_player, phase: state().phase, stack: state().stack.length, life: state().players[0].life });

let adapter: WasmAdapter;

describe("your own last step in real WASM", () => {
  beforeAll(async () => {
    const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
    await init({ module_or_path: await WebAssembly.compile(bytes) });
    const faces = await readIntegrationCards();
    const cards = JSON.stringify(Object.fromEntries(["forest", "island", "mountain", "lightning bolt", "counterspell"].map((name) => [name, faces[name]])));
    vi.stubGlobal("Worker", undefined);
    vi.stubGlobal("fetch", async () => new Response(cards));
    adapter = new WasmAdapter();
    await adapter.initialize();
    await adapter.warmCardDatabase();
  }, 120_000);
  afterEach(() => {
    cleanup();
    abandonPendingDispatches();
    useGameStore.setState({ adapter: null });
    useGameStore.getState().reset();
  });
  afterAll(() => {
    adapter?.dispose();
    vi.unstubAllGlobals();
  });

  it.each([["End turn", endTurn], ["the plain pass", pass]])("%s ends the turn when nobody responds", (_name, press) => {
    reachLastStep({ counterspell: false });
    apply(0, press);
    apply(1, pass);
    expect(turn().active).toBe(1);
  });

  it("End turn: a response gives you priority, and once it resolves the turn ends without asking again", () => {
    reachLastStep({ counterspell: true });
    apply(0, endTurn);
    respondWithBolt();
    waitsFor(0);
    expect(turn()).toEqual({ active: 0, phase: "End", stack: 1, life: 20 });

    apply(0, pass);
    expect(turn()).toEqual({ active: 0, phase: "End", stack: 0, life: 17 });
    waitsFor(1);
    apply(1, pass);
    expect(turn().active).toBe(1);
  });

  it("the plain pass asks you again after the response resolves", () => {
    reachLastStep({ counterspell: true });
    apply(0, pass);
    respondWithBolt();
    waitsFor(0);
    apply(0, pass);
    expect(turn()).toEqual({ active: 0, phase: "End", stack: 0, life: 17 });
    waitsFor(0);
  });

  it("Stop passing cancels End turn: you are asked again after the response resolves", () => {
    reachLastStep({ counterspell: true });
    apply(0, endTurn);
    respondWithBolt();
    apply(0, { type: "CancelAutoPass" });
    waitsFor(0);
    apply(0, pass);
    expect(turn()).toEqual({ active: 0, phase: "End", stack: 0, life: 17 });
    waitsFor(0);
  });

  it("Fewer stops: a response you can answer stops End turn", () => {
    reachLastStep({ counterspell: true });
    apply(0, { type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } });
    endTurnFewerStops();
    respondWithBolt();
    waitsFor(0);
    expect(turn()).toEqual({ active: 0, phase: "End", stack: 1, life: 20 });
  });

  it("Fewer stops: a response you cannot answer does not stop End turn", () => {
    reachLastStep({ counterspell: false });
    apply(0, { type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } });
    endTurnFewerStops();
    respondWithBolt();
    expect(turn()).toEqual({ active: 0, phase: "End", stack: 0, life: 17 });
    waitsFor(1);
    apply(1, pass);
    expect(turn().active).toBe(1);
  });

  // The real buttons and Space, through the store and the real adapter: each sends the action its label names.
  describe("pressing the buttons", () => {
    function Keys() {
      useKeyboardShortcuts();
      return null;
    }
    /** Seat 0's last step on screen, played by this client. */
    async function show(mode: "Standard" | "SkipLowUseWindows" = "Standard") {
      reachLastStep({ counterspell: true });
      if (mode !== "Standard") apply(0, { type: "SetPriorityPassingMode", data: { mode } });
      usePreferencesStore.setState({ animationSpeedMultiplier: 0, priorityPassingMode: mode });
      act(() => {
        useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
        useGameStore.setState({ gameMode: "local" });
      });
      const checkpoint = JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
      await expect(useGameStore.getState().resumeGame("last-step", adapter, checkpoint)).resolves.toBe("installed");
      render(<><ActionButton /><Keys /></>);
    }
    const handedOn = () => vi.waitFor(() => waitsFor(1), { timeout: 15_000 });
    const pressSpace = () => act(() => {
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true }));
    });

    it.each([
      ["Go to Next Turn", () => fireEvent.click(screen.getByRole("button", { name: "Go to Next Turn" }))],
      ["Space", pressSpace],
    ])("%s passes once: after the response resolves you are asked again", async (_name, press) => {
      await show();
      expect(screen.getByRole("button", { name: "End turn" })).toBeTruthy();
      press();
      await handedOn();
      respondWithBolt();
      waitsFor(0);
      apply(0, pass);
      expect(turn()).toEqual({ active: 0, phase: "End", stack: 0, life: 17 });
      waitsFor(0);
    }, 60_000);

    it.each(["Standard", "SkipLowUseWindows"] as const)("End turn on %s: after the response resolves the turn ends without asking again", async (mode) => {
      await show(mode);
      fireEvent.click(screen.getByRole("button", { name: "End turn" }));
      await handedOn();
      respondWithBolt();
      waitsFor(0);
      expect(turn()).toEqual({ active: 0, phase: "End", stack: 1, life: 20 });
      apply(0, pass);
      expect(turn()).toEqual({ active: 0, phase: "End", stack: 0, life: 17 });
      waitsFor(1);
      apply(1, pass);
      expect(turn().active).toBe(1);
    }, 60_000);
  });
});
