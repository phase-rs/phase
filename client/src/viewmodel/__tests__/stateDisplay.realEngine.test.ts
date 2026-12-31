import { describe, expect, it } from "vitest";

import {
  buildGameState,
  buildPlayers,
} from "../../test/factories/gameStateFactory.ts";
import { formatLifeReadout, lifeReadout } from "../../hooks/useDisplayedLife.ts";
import { lifeBarModel } from "../lifeBar.ts";
import { seatTurnTone, stateDisplayFor } from "../stateDisplay.ts";

/**
 * Check 12 of audit/series/PREPUSH-CHECKLIST.md. This file does NOT run the engine:
 * the `derived` values below are constants CAPTURED once from the real engine (wasm)
 * with the entry-13 frame script, by loading these tables through "Load Game State"
 * and reading
 * `useGameStore.getState().gameState.derived` (audit/series/e13-frames/lookgate/
 * results-e13-derived.json, 2026-12-05). They are the shapes
 * `turn_view` and `life_views` publish (crates/engine/src/game/derived_views.rs
 * `life_views` / `turn_view`), including the omissions: a pooled side publishes
 * `shared_life` and no per-seat `starting_life`. `twoHeadedGiantSideGone` is NOT a
 * capture: it is the projection derived from `life_views`/`shared_life_members`
 * (living seats only) for a table whose second side was eliminated. The
 * `life_projections` values are not a capture either: Rust pins them for these
 * four tables (crates/engine/tests/integration/life_bar_projection.rs
 * `client_display_tables_publish_these_projections`).
 */
const full = (starting: number) => ({
  tier: "High",
  bar: { starting, filled: starting, layer: 0, layer_filled: 0, surplus: 0 },
});
const AHEAD = { tier: "High", bar: { starting: 30, filled: 22, layer: 0, layer_filled: 0, surplus: 0 } };
const BEHIND = { tier: "Mid", bar: { starting: 30, filled: 8, layer: 0, layer_filled: 0, surplus: 0 } };

const REAL = {
  standard2: {
    seats: 2,
    active: 1,
    derived: {
      pass_destination: null,
      turn: { owner: { type: "Individual", data: 1 } },
      shared_life: null,
      starting_life: { "0": 20, "1": 20 },
      life_projections: { "0": full(20), "1": full(20) },
    },
  },
  ffa4: {
    seats: 4,
    active: 2,
    derived: {
      pass_destination: null,
      turn: { owner: { type: "Individual", data: 2 } },
      shared_life: null,
      starting_life: { "0": 40, "1": 40, "2": 40, "3": 40 },
      life_projections: { "0": full(40), "1": full(40), "2": full(40), "3": full(40) },
    },
  },
  twoHeadedGiant: {
    seats: 4,
    active: 1,
    derived: {
      pass_destination: null,
      turn: { owner: { type: "Team", data: [0, 1] } },
      shared_life: [
        { current: 22, starting: 30, members: [0, 1] },
        { current: 8, starting: 30, members: [2, 3] },
      ],
      starting_life: null,
      life_projections: { "0": AHEAD, "1": AHEAD, "2": BEHIND, "3": BEHIND },
    },
  },
  // Side [2,3] has been eliminated (CR 810.8). `life_views` skips dead seats
  // (derived_views.rs `is_alive`) and `shared_life_members` lists living seats only
  // (topology.rs), so only the surviving side has a `shared_life` entry. A departed
  // seat's projection is a tier with no bar, and pooled seats have no starting_life.
  twoHeadedGiantSideGone: {
    seats: 4,
    active: 0,
    // The stored shares of that Rust table; seats 2 and 3 are out of the game.
    eliminated: [2, 3],
    lives: [15, 7, 4, 4],
    derived: {
      pass_destination: null,
      turn: { owner: { type: "Team", data: [0, 1] } },
      shared_life: [{ current: 22, starting: 30, members: [0, 1] }],
      starting_life: null,
      life_projections: { "0": AHEAD, "1": AHEAD, "2": { tier: "Low" }, "3": { tier: "Low" } },
    },
  },
} as const;

function viewFor(table: (typeof REAL)[keyof typeof REAL], perspective: number) {
  const gameState = buildGameState({
    turn_number: 3,
    stack: [],
    players: buildPlayers(Array.from({ length: table.seats }, (_, i) => (
      "lives" in table
        ? { id: i, life: table.lives[i], is_eliminated: (table.eliminated as readonly number[]).includes(i) }
        : { id: i }
    ))),
    eliminated_players: "eliminated" in table ? [...table.eliminated] : [],
    active_player: table.active,
    // The real engine's derived object is the value under test, cast only at
    // this one boundary because the factory types the rest of `derived`.
    derived: table.derived as never,
  });
  return {
    gameState,
    display: stateDisplayFor({
      gameState,
      waitingFor: null,
      perspective,
      canActLocal: false,
      autoPass: null,
      spectating: false,
    }),
  };
}

describe("entry 13 against derived views captured from the engine", () => {
  it("2 players: only the active seat carries the turn mark", () => {
    const { display } = viewFor(REAL.standard2, 0);
    expect(display.turn).toBe("theirs");
    expect(seatTurnTone(display, 0)).toBeNull();
    expect(seatTurnTone(display, 1)).toBe("rose");
  });

  it("4 seats: one active seat, the other three unmarked", () => {
    const { display } = viewFor(REAL.ffa4, 0);
    expect([0, 1, 2, 3].map((s) => seatTurnTone(display, s))).toEqual([
      null,
      null,
      "rose",
      null,
    ]);
  });

  it("2HG: the team owner marks both teammates, from either member's view", () => {
    const mine = viewFor(REAL.twoHeadedGiant, 0).display;
    expect([0, 1, 2, 3].map((s) => seatTurnTone(mine, s))).toEqual([
      "emerald",
      "emerald",
      null,
      null,
    ]);
    const theirs = viewFor(REAL.twoHeadedGiant, 2).display;
    expect([0, 1, 2, 3].map((s) => seatTurnTone(theirs, s))).toEqual([
      "rose",
      "rose",
      null,
      null,
    ]);
  });

  it("bars are drawn against the published starting total: per seat, or the pooled side's", () => {
    const starting = (table: (typeof REAL)[keyof typeof REAL], seat: number) =>
      lifeReadout(viewFor(table, 0).gameState, seat).projection?.bar?.starting;
    expect(starting(REAL.standard2, 1)).toBe(20);
    expect(starting(REAL.ffa4, 3)).toBe(40);
    // 2HG publishes no per-seat starting_life, so every seat reads its side's 30.
    expect([0, 1, 2, 3].map((s) => starting(REAL.twoHeadedGiant, s))).toEqual([30, 30, 30, 30]);
  });

  it("a pooled side draws one bar width for both members: 22 of 30 fills 73.33%", () => {
    const hg = viewFor(REAL.twoHeadedGiant, 0).gameState;
    // Each member is read through the published side, so both seats get the side's
    // 22, and the width is a number, not an equality of two copies of one input.
    for (const seat of [0, 1]) {
      const model = lifeBarModel(lifeReadout(hg, seat));
      expect(model?.fillPercent).toBeCloseTo(73.333, 2);
      expect(model?.surplus).toBe(0);
    }
    const opposing = lifeBarModel(lifeReadout(hg, 2));
    expect(opposing?.fillPercent).toBeCloseTo(26.667, 2);
    expect(opposing?.baseClass).toBe("bg-yellow-400");
  });

  it("a departed pooled side publishes no total: its seats draw no bar, the survivors keep theirs", () => {
    const hg = viewFor(REAL.twoHeadedGiantSideGone, 0).gameState;
    // Number, tier and bar of one plate: survivors read the side's 22 and its
    // projection, departed seats their stored share with a tier and no bar.
    expect([0, 1, 2, 3].map((seat) => {
      const readout = lifeReadout(hg, seat);
      return [formatLifeReadout(readout), readout.projection?.tier, lifeBarModel(readout)?.fillPercent.toFixed(1) ?? null];
    })).toEqual([
      ["22", "High", "73.3"],
      ["22", "High", "73.3"],
      ["4", "Low", null],
      ["4", "Low", null],
    ]);
  });
});
