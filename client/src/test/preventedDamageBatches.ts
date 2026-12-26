import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import type { CombatState, GameEvent, GameState } from "../adapter/types.ts";
import { normalizeEvents } from "../animation/eventNormalizer.ts";
import type { AnimationStep, PacingCategory } from "../animation/types.ts";
import { buildGameObject, buildObjectMap } from "./factories/gameObjectFactory.ts";
import { buildGameState } from "./factories/gameStateFactory.ts";

export interface Response {
  combat: CombatState | null;
  events: GameEvent[];
}

export interface Batch {
  viewer: number;
  cards: Record<string, string>;
  responses: Response[];
}

const fixturesDir = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "../../../fixtures/adapter-contract",
);
const batches = JSON.parse(
  readFileSync(resolve(fixturesDir, "prevented_damage_batches.json"), "utf8"),
) as Record<string, Batch>;

/** Printed power and toughness of the fixture's creatures. */
export const printed: Record<string, [number, number]> = {
  "Baneslayer Angel": [5, 5],
  "Child of Night": [2, 1],
  "Colossal Dreadmaw": [6, 6],
  "Craw Wurm": [6, 4],
  "Gatta and Luzzu": [1, 1],
  "Grizzly Bears": [2, 2],
  "Hill Giant": [3, 3],
  "Kogla, the Titan Ape": [7, 6],
  "Llanowar Elves": [1, 1],
  "Mirran Crusader": [2, 2],
  "Palisade Giant": [2, 7],
  "Rhox Faithmender": [1, 5],
  "Serra Angel": [4, 4],
  "Temple Altisaur": [3, 4],
  "Walking Ballista": [0, 0],
  "War Mammoth": [3, 3],
  "White Knight": [2, 2],
};

export function stateFor(cards: Record<string, string>, combat: CombatState | null): GameState {
  const objects = Object.entries(cards).map(([id, name]) => {
    const stats = printed[name];
    if (!stats) return buildGameObject({ id: Number(id), name });
    const [power, toughness] = stats;
    return buildGameObject({
      id: Number(id),
      name,
      power,
      toughness,
      base_power: power,
      base_toughness: toughness,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    });
  });
  return buildGameState({ objects: buildObjectMap(...objects), combat });
}

export function batch(name: string): Batch {
  const found = batches[name];
  if (!found) throw new Error(`missing prevented damage batch: ${name}`);
  return found;
}

/** Each response's events normalized on their own, with the state that response started from. */
export function stepsOf(
  name: string,
  { responses = batch(name).responses, pacingMultipliers }: {
    responses?: Response[];
    pacingMultipliers?: Record<PacingCategory, number>;
  } = {},
): AnimationStep[][] {
  const { cards } = batch(name);
  return responses.map((response) => normalizeEvents(response.events, {
    preEventState: stateFor(cards, response.combat),
    ...(pacingMultipliers ? { pacingMultipliers } : {}),
  }));
}
