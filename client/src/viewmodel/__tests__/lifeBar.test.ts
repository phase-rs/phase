import { describe, expect, it } from "vitest";

import {
  buildFormatConfig,
  buildGameState,
  buildPlayers,
} from "../../test/factories/gameStateFactory.ts";
import {
  LIFE_LAYER_COLORS,
  lifeBarModel,
  lifeTier,
  startingLifeForSeat,
} from "../lifeBar.ts";

describe("lifeBarModel", () => {
  it("fills to the starting total and takes the base colour from the life tier", () => {
    const model = lifeBarModel({ magnitude: "Finite", life: 20 }, 20);

    expect(model).toMatchObject({
      fillPercent: 100,
      ghostPercent: 100,
      baseClass: "bg-green-400",
      layer: 0,
      overPercent: 0,
      overColor: null,
      underPercent: 0,
      underColor: null,
      numberColorHex: null,
      numberClassName: "text-green-400",
      surplus: 0,
    });
  });

  it("takes the tiers from fractions of the starting total, as the mock-up does", () => {
    // overview/life-bar.html `colour`: green above half, yellow above a quarter,
    // strict `>`, so the boundary values fall to the lower tier.
    const tier = (life: number, start: number) =>
      lifeTier({ magnitude: "Finite", life }, start);
    expect([tier(11, 20), tier(10, 20), tier(6, 20), tier(5, 20)]).toEqual([
      "high",
      "mid",
      "mid",
      "low",
    ]);
    // A 2HG side (30) and a Commander seat (40) scale with their own total.
    expect([tier(16, 30), tier(15, 30), tier(8, 30), tier(7, 30)]).toEqual([
      "high",
      "mid",
      "mid",
      "low",
    ]);
    expect([tier(21, 40), tier(20, 40), tier(11, 40), tier(10, 40)]).toEqual([
      "high",
      "mid",
      "mid",
      "low",
    ]);
    // No engine total: the mock-up's own 20 stands in, and `∞` is always high.
    expect(lifeTier({ magnitude: "Finite", life: 10 })).toBe("mid");
    expect(lifeTier({ magnitude: "Unbounded" }, 20)).toBe("high");
    // The bar and the number read the same tier at the same total.
    expect(lifeBarModel({ magnitude: "Finite", life: 15 }, 30)).toMatchObject({
      baseClass: "bg-yellow-400",
      numberClassName: "text-yellow-400",
    });
  });

  it("keeps the base fill and the number on one tier", () => {
    expect(lifeBarModel({ magnitude: "Finite", life: 6 }, 20)).toMatchObject({
      fillPercent: 30,
      baseClass: "bg-yellow-400",
      numberClassName: "text-yellow-400",
    });
    expect(lifeBarModel({ magnitude: "Finite", life: 3 }, 20)).toMatchObject({
      fillPercent: 15,
      baseClass: "bg-red-400",
      numberClassName: "text-red-400",
    });
  });

  it("fills the 2x layer over the base and colours the number with it", () => {
    const model = lifeBarModel({ magnitude: "Finite", life: 25 }, 20);

    expect(model).toMatchObject({
      fillPercent: 100,
      layer: 1,
      overPercent: 25,
      overColor: LIFE_LAYER_COLORS[0],
      underPercent: 0,
      underColor: null,
      numberColorHex: LIFE_LAYER_COLORS[0],
      surplus: 5,
    });
  });

  it("keeps a completed 2x layer full while the 3x layer fills over it", () => {
    const atTwo = lifeBarModel({ magnitude: "Finite", life: 40 }, 20);
    expect(atTwo).toMatchObject({
      layer: 1,
      overPercent: 100,
      overColor: LIFE_LAYER_COLORS[0],
      underPercent: 0,
    });

    const atThree = lifeBarModel({ magnitude: "Finite", life: 60 }, 20);
    expect(atThree).toMatchObject({
      layer: 2,
      overPercent: 100,
      overColor: LIFE_LAYER_COLORS[1],
      underPercent: 100,
      underColor: LIFE_LAYER_COLORS[0],
    });
  });

  it("caps at the 10x layer and keeps it full beyond", () => {
    const atTen = lifeBarModel({ magnitude: "Finite", life: 200 }, 20);
    expect(atTen).toMatchObject({
      layer: 9,
      overPercent: 100,
      overColor: LIFE_LAYER_COLORS[8],
      underPercent: 100,
      underColor: LIFE_LAYER_COLORS[7],
    });

    const beyond = lifeBarModel({ magnitude: "Finite", life: 220 }, 20);
    expect(beyond).toMatchObject({
      layer: 9,
      overPercent: 100,
      overColor: LIFE_LAYER_COLORS[8],
    });
  });

  it("never draws below zero or above a full base bar", () => {
    expect(lifeBarModel({ magnitude: "Finite", life: -4 }, 20)).toMatchObject({
      fillPercent: 0,
      ghostPercent: 0,
      overPercent: 0,
      numberColorHex: null,
    });
    expect(lifeBarModel({ magnitude: "Finite", life: 0 }, 20)).toMatchObject({
      fillPercent: 0,
      baseClass: "bg-red-400",
    });
  });

  it("draws nothing for an unbounded total or an unknown starting total", () => {
    expect(lifeBarModel({ magnitude: "Unbounded" }, 20)).toBeNull();
    expect(lifeBarModel({ magnitude: "Finite", life: 20 }, null)).toBeNull();
    expect(lifeBarModel({ magnitude: "Finite", life: 20 }, 0)).toBeNull();
  });
});

describe("startingLifeForSeat", () => {
  it("reads an individual seat's per-seat value", () => {
    // The engine publishes `starting_life` only for seats that draw their own
    // bar; a shared-life seat is absent from this map.
    const state = buildGameState({
      players: buildPlayers([0, 1]),
      derived: { starting_life: { "0": 40, "1": 20 } },
    });

    expect(startingLifeForSeat(state, 0)).toBe(40);
    expect(startingLifeForSeat(state, 1)).toBe(20);
  });

  it("renders each format's engine-published total verbatim", () => {
    // The seeding rules live in the engine; the client only reads its answer.
    const archenemy = buildGameState({
      players: buildPlayers([0, 1, 2]),
      derived: { starting_life: { "0": 40, "1": 20, "2": 20 } },
    });
    const archenemyCommander = buildGameState({
      players: buildPlayers([0, 1, 2]),
      derived: {
        starting_life: { "0": 60 },
        shared_life: [{ current: 60, starting: 60, members: [1, 2] }],
      },
    });
    const horde = buildGameState({
      players: buildPlayers([0, 1, 2]),
      derived: {
        starting_life: { "0": 30 },
        shared_life: [{ current: 85, starting: 85, members: [1, 2] }],
      },
    });

    expect(startingLifeForSeat(archenemy, 0)).toBe(40);
    expect(startingLifeForSeat(archenemy, 1)).toBe(20);
    expect(startingLifeForSeat(archenemyCommander, 0)).toBe(60);
    expect(startingLifeForSeat(archenemyCommander, 2)).toBe(60);
    expect(startingLifeForSeat(horde, 0)).toBe(30);
    expect(startingLifeForSeat(horde, 2)).toBe(85);
  });

  it("draws no bar for a seat the engine omitted (no life total)", () => {
    const state = buildGameState({
      players: buildPlayers([0, 1, 2]),
      derived: { starting_life: { "0": 43, "2": 42 } },
    });

    expect(startingLifeForSeat(state, 1)).toBeNull();
  });

  it("draws a shared-life plate against the side's total, not the seat's share", () => {
    // CR 810.9a: 2HG seeds each seat with 15 of the team's 30. The plate shows
    // the team's number, so the bar's denominator is the same 30.
    const state = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      derived: {
        // The engine publishes one entry per side and no per-seat share for a
        // shared-life seat.
        shared_life: [
          { current: 15, starting: 30, members: [0, 1] },
          { current: 30, starting: 30, members: [2, 3] },
        ],
      },
    });

    expect(startingLifeForSeat(state, 0)).toBe(30);
    expect(startingLifeForSeat(state, 1)).toBe(30);
    expect(startingLifeForSeat(state, 2)).toBe(30);

    const model = lifeBarModel({ magnitude: "Finite", life: 15 }, startingLifeForSeat(state, 0));
    expect(model).toMatchObject({ fillPercent: 50, surplus: 0, layer: 0 });
  });

  it("never falls back to format arithmetic when the engine published nothing", () => {
    const state = buildGameState({
      format_config: buildFormatConfig({
        format: "TwoHeadedGiant",
        team_based: true,
        starting_life: 30,
      }),
    });

    expect(startingLifeForSeat(state, 0)).toBeNull();
    expect(startingLifeForSeat({ ...state, derived: {} }, 0)).toBeNull();
    expect(startingLifeForSeat({ ...state, derived: undefined }, 0)).toBeNull();
    expect(startingLifeForSeat(null, 0)).toBeNull();
  });
});
