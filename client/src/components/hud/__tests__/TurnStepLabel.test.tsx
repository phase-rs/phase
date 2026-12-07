/**
 * CR 805.4a: the step label's turn half. A teammate's shared turn must read as
 * the team's (emerald), and at 3+ seats the label must name the player or the
 * team instead of a faceless "Opponent's turn". Rendered against the real i18n
 * and stores so the copy is what a player sees.
 */
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DerivedViews, FormatConfig } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import {
  buildFormatConfig,
  buildGameState,
  buildPlayers,
} from "../../../test/factories/gameStateFactory.ts";
import { TurnStepLabel } from "../TurnStepLabel.tsx";

function setup(opts: {
  seat: number;
  players: number;
  activePlayer: number;
  derived?: DerivedViews;
  formatConfig?: FormatConfig;
  names?: Array<[number, string]>;
}) {
  useGameStore.setState({
    gameMode: "online",
    gameState: buildGameState({
      turn_number: 4,
      phase: "PreCombatMain",
      active_player: opts.activePlayer,
      players: buildPlayers(Array.from({ length: opts.players }, (_, id) => id)),
      derived: opts.derived,
      format_config: opts.formatConfig ?? buildFormatConfig(),
    }),
    waitingFor: null,
  });
  useMultiplayerStore.setState({
    activePlayerId: opts.seat,
    isSpectator: false,
    playerNames: new Map<number, string>(opts.names ?? []),
  });
}

describe("TurnStepLabel", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({
      activePlayerId: null,
      isSpectator: false,
      playerNames: new Map(),
    });
  });
  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({
      activePlayerId: null,
      isSpectator: false,
      playerNames: new Map(),
    });
  });

  it("reads a teammate's shared team turn as your team's, in emerald", () => {
    setup({
      seat: 0,
      players: 4,
      activePlayer: 1,
      derived: { turn: { owner: { type: "Team", data: [0, 1] } } },
      formatConfig: buildFormatConfig({
        format: "TwoHeadedGiant",
        team_based: true,
        starting_life: 30,
      }),
    });

    render(<TurnStepLabel />);
    const label = screen.getByTestId("turn-step-label");
    expect(label).toHaveTextContent("Your team's turn");
    expect(label).not.toHaveTextContent("Opponent's turn");
    expect(label).toHaveClass("text-emerald-300");
  });

  it("backs the step line with the compact HUD surface in both placements", () => {
    setup({ seat: 0, players: 2, activePlayer: 1 });

    const floating = render(<TurnStepLabel />);
    const label = screen.getByTestId("turn-step-label");
    expect(label).toHaveClass(
      "bg-slate-950/90",
      "border",
      "border-white/15",
      "rounded-md",
      "px-1.5",
      "py-0.5",
    );
    // The backing hugs the text: the floating copy is absolutely positioned.
    expect(label).toHaveClass("absolute");
    floating.unmount();

    render(<TurnStepLabel placement="inline" />);
    const inline = screen.getByTestId("turn-step-label");
    expect(inline).toHaveClass(
      "inline-block",
      "max-w-full",
      "truncate",
      "bg-slate-950/90",
      "border-white/15",
      "rounded-md",
      "text-[11px]",
    );
  });

  it("names the individual opponent at a 3+ player table", () => {
    setup({
      seat: 0,
      players: 3,
      activePlayer: 2,
      derived: { turn: { owner: { type: "Individual", data: 2 } } },
      names: [[2, "Sorin"]],
    });

    render(<TurnStepLabel />);
    const label = screen.getByTestId("turn-step-label");
    expect(label).toHaveTextContent("Sorin's turn");
    expect(label).not.toHaveTextContent("Opponent's turn");
    expect(label).toHaveClass("text-rose-300");
  });

  it("names the opposing team's seats at a four-seat team table", () => {
    setup({
      seat: 0,
      players: 4,
      activePlayer: 3,
      derived: { turn: { owner: { type: "Team", data: [2, 3] } } },
      names: [
        [2, "Karn"],
        [3, "Sorin"],
      ],
      formatConfig: buildFormatConfig({
        format: "TwoHeadedGiant",
        team_based: true,
        starting_life: 30,
      }),
    });

    render(<TurnStepLabel />);
    const label = screen.getByTestId("turn-step-label");
    expect(label).toHaveTextContent("Karn and Sorin's turn");
    expect(label).not.toHaveTextContent("Opponent's turn");
  });

  it("keeps the two-player wording when the wire carries no turn owner", () => {
    setup({ seat: 0, players: 2, activePlayer: 1 });

    render(<TurnStepLabel />);
    const label = screen.getByTestId("turn-step-label");
    expect(label).toHaveTextContent("Opponent's turn");
    expect(label).toHaveClass("text-rose-300");
  });

  it("reads a no-owner turn (CR 800.4j) neutrally instead of naming the departed seat", () => {
    setup({
      seat: 0,
      players: 3,
      // The engine keeps `active_player` on the departed seat (CR 800.4j):
      // turn order still runs from it, but nobody owns the turn.
      activePlayer: 2,
      derived: { turn: { owner: null } },
      names: [[2, "Sorin"]],
    });

    render(<TurnStepLabel />);
    const label = screen.getByTestId("turn-step-label");
    expect(label).toHaveTextContent("Turn continues (no active player)");
    expect(label).not.toHaveTextContent("Sorin");
    expect(label).toHaveClass("text-slate-300");
  });

  // The boxes are the ones measured on a 320x568 phone: the action panel's
  // column starts at x=172, and the line centres on the plate at x=136.
  function layOut({ labelWidth, labelTop }: { labelWidth: number; labelTop: number }) {
    const panel = document.createElement("div");
    panel.setAttribute("data-mobile-action-right", "");
    document.body.appendChild(panel);
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(
      function (this: Element) {
        if (this === panel) return new DOMRect(172, 378, 136, 120);
        if (this.getAttribute("data-testid") !== "turn-step-label") return new DOMRect();
        const style = (this as HTMLElement).style;
        const { marginLeft } = style;
        const width = parseFloat(style.width) || labelWidth;
        return new DOMRect(136 - width / 2 + (parseFloat(marginLeft) || 0), labelTop, width, 20);
      },
    );
    setup({ seat: 0, players: 2, activePlayer: 1 });
    render(<TurnStepLabel />);
    const label = screen.getByTestId("turn-step-label");
    return {
      label,
      remove: () => {
        panel.remove();
        vi.restoreAllMocks();
      },
    };
  }

  it("moves the floating line left of the action panel where the two are level", () => {
    const { label, remove } = layOut({ labelWidth: 150, labelTop: 383 });
    // Right edge 211 comes back to 166, six pixels short of the panel.
    expect(label.style.marginLeft).toBe("-45px");
    expect(label.style.width).toBe("");
    expect(label.style.whiteSpace).toBe("");
    remove();
  });

  it("wraps the floating line only when the room left of the panel is too small", () => {
    const { label, remove } = layOut({ labelWidth: 220, labelTop: 383 });
    expect(label.style.width).toBe("158px");
    expect(label.style.whiteSpace).toBe("normal");
    expect(label.getBoundingClientRect().left).toBe(8);
    expect(label.getBoundingClientRect().right).toBe(166);
    remove();
  });

  it("leaves the floating line where it is when it sits above the action panel", () => {
    const { label, remove } = layOut({ labelWidth: 150, labelTop: 340 });
    expect(label.style.marginLeft).toBe("");
    expect(label.style.width).toBe("");
    remove();
  });
});
