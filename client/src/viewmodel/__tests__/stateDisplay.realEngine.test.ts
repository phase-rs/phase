import { describe, expect, it } from "vitest";

import {
  buildGameState,
  buildPlayers,
} from "../../test/factories/gameStateFactory.ts";
import { lifeBarModel, startingLifeForSeat } from "../lifeBar.ts";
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
 * (living seats only) for a table whose second side was eliminated.
 */
const REAL = {
  standard2: {
    seats: 2,
    active: 1,
    derived: {
      pass_destination: null,
      turn: { owner: { type: "Individual", data: 1 } },
      shared_life: null,
      starting_life: { "0": 20, "1": 20 },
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
    },
  },
  // Side [2,3] has been eliminated (CR 810.8). `life_views` skips dead seats
  // (derived_views.rs `is_alive`) and `shared_life_members` lists living seats only
  // (topology.rs), so the engine publishes ONLY the surviving side: no entry for the
  // departed seats anywhere, and no per-seat starting_life for pooled seats.
  twoHeadedGiantSideGone: {
    seats: 4,
    active: 0,
    derived: {
      pass_destination: null,
      turn: { owner: { type: "Team", data: [0, 1] } },
      shared_life: [{ current: 22, starting: 30, members: [0, 1] }],
      starting_life: null,
    },
  },
} as const;

function viewFor(table: (typeof REAL)[keyof typeof REAL], perspective: number) {
  const gameState = buildGameState({
    turn_number: 3,
    stack: [],
    players: buildPlayers(Array.from({ length: table.seats }, (_, i) => i)),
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

  it("starting totals come from the published views: per seat, or the pooled side's", () => {
    expect(startingLifeForSeat(viewFor(REAL.standard2, 0).gameState, 1)).toBe(20);
    expect(startingLifeForSeat(viewFor(REAL.ffa4, 0).gameState, 3)).toBe(40);
    // 2HG publishes no per-seat starting_life, so every seat reads its side's 30.
    const hg = viewFor(REAL.twoHeadedGiant, 0).gameState;
    expect([0, 1, 2, 3].map((s) => startingLifeForSeat(hg, s))).toEqual([30, 30, 30, 30]);
  });

  it("a pooled side draws one bar width for both members: 22 of 30 fills 73.33%", () => {
    const hg = viewFor(REAL.twoHeadedGiant, 0).gameState;
    // Each member is read through the published side, so both seats get the side's
    // 22, and the width is a number, not an equality of two copies of one input.
    for (const seat of [0, 1]) {
      const model = lifeBarModel({ magnitude: "Finite", life: 22 }, startingLifeForSeat(hg, seat));
      expect(model?.fillPercent).toBeCloseTo(73.333, 2);
      expect(model?.surplus).toBe(0);
    }
    const opposing = lifeBarModel({ magnitude: "Finite", life: 8 }, startingLifeForSeat(hg, 2));
    expect(opposing?.fillPercent).toBeCloseTo(26.667, 2);
    expect(opposing?.baseClass).toBe(lifeBarModel({ magnitude: "Finite", life: 8 }, 30)?.baseClass);
  });

  it("odd starting totals and impacts draw exact widths", () => {
    // 31 start / 30 now: 96.77%, no surplus.
    const odd = lifeBarModel({ magnitude: "Finite", life: 30 }, 31);
    expect(odd?.fillPercent).toBeCloseTo(96.774, 2);
    expect(odd?.surplus).toBe(0);
    // Gaining past the start: 46 of 31 is the 2x layer at 48.39% over a full base.
    const over = lifeBarModel({ magnitude: "Finite", life: 46 }, 31);
    expect(over?.fillPercent).toBe(100);
    expect(over?.layer).toBe(1);
    expect(over?.overPercent).toBeCloseTo(48.387, 2);
    expect(over?.surplus).toBe(15);
    // Damage: 31 to 12 is 38.71%, and a lethal hit never draws a negative width.
    expect(lifeBarModel({ magnitude: "Finite", life: 12 }, 31)?.fillPercent).toBeCloseTo(38.71, 2);
    expect(lifeBarModel({ magnitude: "Finite", life: -4 }, 31)?.fillPercent).toBe(0);
  });

  it("a departed pooled side publishes no total: its seats draw no bar, the survivors keep theirs", () => {
    const hg = viewFor(REAL.twoHeadedGiantSideGone, 0).gameState;
    // Survivors read the side's published total; departed seats appear nowhere.
    expect(startingLifeForSeat(hg, 0)).toBe(30);
    expect(startingLifeForSeat(hg, 1)).toBe(30);
    expect(startingLifeForSeat(hg, 2)).toBeNull();
    expect(startingLifeForSeat(hg, 3)).toBeNull();
    expect(lifeBarModel({ magnitude: "Finite", life: 0 }, startingLifeForSeat(hg, 3))).toBeNull();
    expect(lifeBarModel({ magnitude: "Finite", life: 22 }, startingLifeForSeat(hg, 0))?.fillPercent).toBeCloseTo(73.333, 2);
  });
});
