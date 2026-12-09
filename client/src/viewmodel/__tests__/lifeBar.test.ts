import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import type { LifeProjection } from "../../adapter/types.ts";
import { lifeReadout, lifeTierClass } from "../../hooks/useDisplayedLife.ts";
import {
  buildFormatConfig,
  buildGameState,
  buildPlayers,
} from "../../test/factories/gameStateFactory.ts";
import { LIFE_LAYER_COLORS, lifeBarModel, type LifeBarModel } from "../lifeBar.ts";

interface ContractRow {
  life: number;
  starting: number;
  /** What the engine computes; `life_bar_projection.rs` pins it to these rows. */
  projection: LifeProjection | null;
  /** The model the client drew when it derived these numbers itself. */
  base_model: LifeBarModel | null;
}

const ROWS = JSON.parse(
  readFileSync(
    resolve(
      dirname(fileURLToPath(import.meta.url)),
      "../../../../fixtures/adapter-contract/life_projection.json",
    ),
    "utf8",
  ),
) as ContractRow[];

describe("lifeBarModel", () => {
  it.each(ROWS)("draws $life of $starting exactly as before", ({ life, projection, base_model }) => {
    expect(
      lifeBarModel({ magnitude: "Finite", life, projection: projection ?? undefined }),
    ).toEqual(base_model);
  });

  it("has one colour for every layer the engine can publish", () => {
    expect(Math.max(...ROWS.map((row) => row.projection?.bar?.layer ?? 0))).toBe(
      LIFE_LAYER_COLORS.length,
    );
  });

  it("draws nothing for an unbounded total, which keeps its tier colour", () => {
    const unbounded = { magnitude: "Unbounded" as const, projection: { tier: "High" as const } };
    expect(lifeBarModel(unbounded)).toBeNull();
    expect(lifeTierClass(unbounded)).toBe("text-green-400");
  });

  it("invents no baseline when the engine published no projection", () => {
    const readout = { magnitude: "Finite" as const, life: 10 };
    expect(lifeBarModel(readout)).toBeNull();
    expect(lifeTierClass(readout)).toBe("");
  });
});

describe("lifeReadout projections", () => {
  const side: LifeProjection = {
    tier: "Mid",
    bar: { starting: 30, filled: 15, layer: 0, layer_filled: 0, surplus: 0 },
  };

  it("reads each seat's published projection, one per member of a shared side", () => {
    const state = buildGameState({
      players: buildPlayers([0, 1, 2]),
      derived: {
        shared_life: [{ current: 15, starting: 30, members: [0, 1] }],
        life_projections: { "0": side, "1": side },
      },
    });

    expect([0, 1, 2].map((seat) => lifeReadout(state, seat).projection)).toEqual([
      side,
      side,
      undefined,
    ]);
  });

  it("derives nothing from starting totals or the format", () => {
    const state = buildGameState({
      format_config: buildFormatConfig({
        format: "TwoHeadedGiant",
        team_based: true,
        starting_life: 30,
      }),
      derived: { starting_life: { "0": 30 } },
    });

    expect(lifeReadout(state, 0).projection).toBeUndefined();
  });
});
