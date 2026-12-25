/** Finished-game results as the engine sends them in `derived.game_record`: one with every field,
 *  and two of older versions without cards, whose damage was not counted or not mentioned. */
import { expect } from "vitest";

import type { DerivedViews, GameState } from "../types";

type GameRecord = NonNullable<DerivedViews["game_record"]>;
type FinishedGame = GameRecord["finished"][number];
type DepartedPlayer = GameRecord["departures"][number]["players"][number];

const commanderDeparture: DepartedPlayer = {
  player: 1,
  reasons: ["CommanderDamage"],
  with_teammate: false,
  place: 2,
  life: 16,
  commander: { name: "Ghalta, Primal Hunger", controller: 0 },
};

const ghalta: NonNullable<FinishedGame["headline_card"]> = {
  player: 0,
  name: "Ghalta, Primal Hunger",
  printed_ref: {
    oracle_id: "2c9b5f1a-0000-4000-8000-000000000001",
    face_name: "Ghalta, Primal Hunger",
  },
  printing: {
    set_code: "RIX",
    collector_number: "130",
    resolved_finish: "nonfoil",
    automatic_art_catalog_version: 1,
  },
  damage: 24,
};

const sparseDeparture: DepartedPlayer = {
  player: 1,
  reasons: ["Conceded"],
  with_teammate: false,
};

const populated: DerivedViews = {
  game_record: {
    departures: [{ turn: 7, players: [commanderDeparture] }],
    finished: [
      {
        game_number: 1,
        winners: [0],
        turn: 7,
        departures: [{ turn: 7, players: [commanderDeparture] }],
        standings: [
          { players: [0], place: 1, won: true, life: 14 },
          { players: [1], place: 2, won: false, life: 16 },
        ],
        top_cards: [
          ghalta,
          {
            player: 1,
            name: "Goblin",
            display_source: "Token",
            token_image_ref: {
              scryfall_id: "token-scryfall-goblin",
              face_name: "Goblin",
              preset_id: "token-goblin",
            },
            token_art: {
              power: 1,
              toughness: 1,
              colors: ["Red"],
              subtypes: ["Goblin"],
              keywords: [],
              has_abilities: false,
            },
            damage: 5,
          },
        ],
        headline_card: ghalta,
        damage_partial: false,
      },
    ],
  },
  shown_result: 0,
};

function sparseFinished(damagePartial: boolean | undefined): FinishedGame {
  return {
    game_number: 1,
    winners: [0],
    turn: null,
    departures: [{ turn: null, players: [sparseDeparture] }],
    standings: [{ players: [0], place: 1, won: true }],
    ...(damagePartial === undefined ? {} : { damage_partial: damagePartial }),
  };
}

const sparse: DerivedViews = {
  game_record: {
    departures: [{ turn: null, players: [sparseDeparture] }],
    finished: [sparseFinished(true)],
  },
  shown_result: 0,
};

const legacy: DerivedViews = {
  game_record: {
    departures: [{ turn: null, players: [sparseDeparture] }],
    finished: [sparseFinished(undefined)],
  },
  shown_result: 0,
};

export interface ResultDerivedCase {
  readonly label: string;
  readonly derived: DerivedViews;
}

export function resultDerivedCases(): ResultDerivedCase[] {
  return [
    { label: "populated", derived: structuredClone(populated) },
    { label: "sparse", derived: structuredClone(sparse) },
    { label: "legacy", derived: structuredClone(legacy) },
  ];
}

/** Strict: a field an adapter drops, renames or sets to `undefined` fails. The running count stays
 *  in the engine. */
export function expectFinishedResult(state: GameState, expected: DerivedViews): void {
  expect(state.derived).toStrictEqual(expected);
  expect(state).not.toHaveProperty("damage_tally");
}
