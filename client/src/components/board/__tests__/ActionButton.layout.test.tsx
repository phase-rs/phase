import { readFileSync } from "node:fs";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EndContinuousEffectOffer, GameState } from "../../../adapter/types";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import {
  buildGameState,
  buildPassOffer,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { ActionButton } from "../ActionButton";
import { forgetPassPresses } from "../../../game/passPressState.ts";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchResolveAll: vi.fn(),
}));

const offer = (group: number, source: string): EndContinuousEffectOffer => ({
  type: "EndContinuousEffect",
  data: { group, source_name: source, cost: { type: "Cost", generic: 0, shards: ["White"] } },
});

function emptyStackWindow(offers: EndContinuousEffectOffer[], companion = false) {
  const state = buildGameState({
    players: buildPlayers([0, 1]),
    seat_order: [0, 1],
    active_player: 0,
    priority_player: 0,
    phase: "PreCombatMain",
    turn_decision_controller: 0,
    waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    auto_pass: {},
    stack: [],
    derived: { ...buildPassOffer({ type: "Step", data: "BeginCombat" }) },
  } as Partial<GameState>);
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, actionPending: false });
  useGameStore.setState({
    gameMode: "online",
    gameState: state,
    waitingFor: state.waiting_for,
    legalActions: companion ? [{ type: "CompanionToHand" }] : [],
    endContinuousEffectOffers: offers,
    viewerInteraction: null,
  });
}

beforeEach(() => vi.mocked(dispatchAction).mockClear());
afterEach(() => {
  cleanup();
  useGameStore.setState({ endContinuousEffectOffers: [], legalActions: [], viewerInteraction: null });
});

describe("the corner panel's rows read top to bottom in DOM order", () => {
  it("without offers: the primary action, then the secondary row", () => {
    emptyStackWindow([]);
    const { container } = render(<ActionButton />);
    const rows = Array.from(container.querySelector("[data-action-button-panel]")!.children);
    expect(rows.map((row) => row.tagName === "BUTTON" ? "primary" : row.className)).toEqual(["primary", "corner-action-secondary"]);
    expect(screen.getAllByRole("button").map((b) => b.textContent?.trim())).toEqual(["Go to Combat", "End turn"]);
  });

  it("gives every engine offer its own full-width row above the primary, never beside Pass turn", () => {
    emptyStackWindow([offer(1, "Calming Licid"), offer(2, "Convulsing Licid")], true);
    const { container } = render(<ActionButton />);
    const panel = container.querySelector("[data-action-button-panel]")!;
    expect(Array.from(panel.children).map((row) => row.tagName === "BUTTON" ? "primary" : row.className)).toEqual([
      "corner-action-offers", "primary", "corner-action-secondary",
    ]);
    const offers = within(panel.querySelector(".corner-action-offers") as HTMLElement).getAllByRole("button");
    expect(offers.map((b) => b.textContent?.replace(/[ \t\n]+/g, " ").trim())).toEqual([
      "Companion to Hand", "End Calming Licid's effect —", "End Convulsing Licid's effect —",
    ]);
    // The secondary row holds only Pass turn: no offer shares it.
    const secondary = within(panel.querySelector(".corner-action-secondary") as HTMLElement).getAllByRole("button");
    expect(secondary.map((b) => b.textContent?.trim())).toEqual(["End turn"]);
    // The whole label names the button, the title repeats it, and the cost is drawn beside it.
    const calming = screen.getByRole("button", { name: /^End Calming Licid's effect/ });
    expect(calming).toHaveAttribute("title", "End Calming Licid's effect —");
    expect(calming.querySelector(".corner-action-offer-label svg, .corner-action-offer-label img")).not.toBeNull();
  });

  it("names each mana ability that has no undo on the board, and undoes the one pressed", () => {
    emptyStackWindow([]);
    const state = useGameStore.getState().gameState!;
    useGameStore.setState({ gameState: { ...state, derived: { ...state.derived, reversible_mana_abilities: [
      { object_id: 41, name: "Lotus Petal" }, { object_id: 42, name: "Treasure" },
    ] } } as GameState });
    const { container } = render(<ActionButton />);
    const offers = within(container.querySelector(".corner-action-offers") as HTMLElement).getAllByRole("button");
    expect(offers.map((b) => b.textContent?.trim())).toEqual(["Undo Lotus Petal mana ability", "Undo Treasure mana ability"]);
    fireEvent.click(offers[1]);
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "UntapLandForMana", data: { object_id: 42 } });
  });

  it("keeps the dash with the word before it, so it never wraps alone", () => {
    emptyStackWindow([offer(1, "Calming Licid")]);
    render(<ActionButton />);
    const text = screen.getByRole("button", { name: /^End Calming/ }).querySelector(".corner-action-offer-text")!;
    expect(text.textContent).toBe("End Calming Licid's effect —");
  });

  it("breaks no word in the middle: the buttons wrap on spaces only", () => {
    emptyStackWindow([offer(1, "Calming Licid")]);
    render(<ActionButton />);
    for (const button of screen.getAllByRole("button")) {
      expect(button.className).toContain("[overflow-wrap:normal]");
      expect(button.className).not.toContain("wrap-anywhere");
      expect(button.className).not.toContain("break-all");
    }
  });

  it("reads engine offers, then the primary, then Pass turn and Resolve All in a spell window", () => {
    const state = buildGameState({
      players: buildPlayers([0, 1]),
      seat_order: [0, 1],
      active_player: 0,
      priority_player: 0,
      phase: "PreCombatMain",
      turn_decision_controller: 0,
      waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
      auto_pass: {},
      stack: [{ id: 400, source_id: 1, controller: 1, kind: { type: "Spell", data: { card_id: 1 } } }],
    } as unknown as Partial<GameState>);
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, actionPending: false });
    useGameStore.setState({
      gameMode: "online", gameState: state, waitingFor: state.waiting_for, legalActions: [],
      endContinuousEffectOffers: [offer(1, "Calming Licid")], viewerInteraction: null,
    });
    render(<ActionButton />);
    expect(screen.getAllByRole("button").map((b) => b.textContent?.replace(/[ \t\n]+/g, " ").trim())).toEqual([
      "End Calming Licid's effect\u00a0—", "Resolve", "End turn", "Resolve all",
    ]);
  });
});

describe("the corner panel's stylesheet draws rows in DOM order", () => {
  const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8");
  const corner = css.slice(css.indexOf(".corner-action-panel {"), css.indexOf("Design-system theme"));

  it("never reverses a direction or reorders an item", () => {
    expect(corner.length).toBeGreaterThan(500);
    expect(corner).not.toMatch(/reverse/);
    expect(corner).not.toMatch(/\border\s*:/);
    expect(corner).toMatch(/flex-direction:\s*column;/);
  });

  it("wraps labels only at spaces", () => {
    expect(corner).toMatch(/overflow-wrap:\s*normal/);
    expect(corner).not.toMatch(/word-break:\s*(break-all|break-word)/);
    expect(corner).not.toMatch(/overflow-wrap:\s*(anywhere|break-word)/);
  });
});
