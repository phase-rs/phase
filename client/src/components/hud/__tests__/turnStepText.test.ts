/**
 * CR 805.4a: the turn half of the step reading. A teammate's shared turn must read as
 * the team's (emerald), and at 3+ seats the reading must name the player or the
 * team instead of a faceless "Opponent's turn". Rendered against the real i18n
 * and stores so the copy is what a player sees.
 */
import { cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { DerivedViews, FormatConfig } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import {
  buildFormatConfig,
  buildGameState,
  buildPlayers,
} from "../../../test/factories/gameStateFactory.ts";
import { useTurnStepText } from "../turnStepText.ts";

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

const read = () => renderHook(() => useTurnStepText()).result.current!;

describe("useTurnStepText", () => {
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

    const text = read();
    expect(text.turn).toContain("Your team's turn");
    expect(text.turn).not.toContain("Opponent's turn");
    expect(text.tone).toBe("text-emerald-300");
  });

  it("names the individual opponent at a 3+ player table", () => {
    setup({
      seat: 0,
      players: 3,
      activePlayer: 2,
      derived: { turn: { owner: { type: "Individual", data: 2 } } },
      names: [[2, "Sorin"]],
    });

    const text = read();
    expect(text.turn).toContain("Sorin's turn");
    expect(text.turn).not.toContain("Opponent's turn");
    expect(text.tone).toBe("text-rose-300");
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

    const text = read();
    expect(text.turn).toContain("Karn and Sorin's turn");
    expect(text.turn).not.toContain("Opponent's turn");
  });

  it("names nobody when the engine published no turn view, whatever active_player says", () => {
    setup({ seat: 0, players: 2, activePlayer: 1 });

    const text = read();
    expect(text.turn).not.toContain("Opponent's turn");
    expect(text.phase).toBeUndefined();
    expect(text.tone).toBe("text-slate-300");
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

    const text = read();
    expect(text.turn).toContain("Turn continues (no active player)");
    expect(text.turn).not.toContain("Sorin");
    expect(text.tone).toBe("text-slate-300");
  });
});
