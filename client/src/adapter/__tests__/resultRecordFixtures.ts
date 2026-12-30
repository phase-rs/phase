/** Results as the engine sends them in `derived`: a game still running, a finished one with every
 *  field, a team that lost to one spell, and two of older versions without cards, whose damage was
 *  not counted or not mentioned. Each frame of a sequence differs from all before it, so a handler
 *  that keeps an old one fails. */
import { expect } from "vitest";

import type { DerivedViews, GameState, ShownCard } from "../types";

type GameRecord = NonNullable<DerivedViews["game_record"]>;
type FinishedGame = GameRecord["finished"][number];
type DepartedPlayer = GameRecord["departures"][number]["players"][number];

const ghaltaCard: ShownCard = {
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
};

const commanderDeparture: DepartedPlayer = {
  player: 1,
  reasons: ["CommanderDamage"],
  with_teammate: false,
  place: 2,
  life: 16,
  commander: { name: "Ghalta, Primal Hunger", controller: 0 },
  final_blow: {
    card: ghaltaCard,
    controller: 0,
    cause: "CommanderDamage",
    amount: 12,
    taken_by: 1,
  },
};

const ghalta: NonNullable<FinishedGame["headline_card"]> = {
  player: 0,
  ...ghaltaCard,
  damage: 24,
};

const sparseDeparture: DepartedPlayer = {
  player: 1,
  reasons: ["Conceded"],
  with_teammate: false,
};

const populated: DerivedViews = {
  game_record: {
    departures: [{ turn: 15, players: [commanderDeparture] }],
    finished: [
      {
        game_number: 1,
        winners: [0],
        turn: 15,
        departures: [{ turn: 15, players: [commanderDeparture] }],
        standings: [
          { players: [0], place: 1, won: true, life: 35 },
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

const earthquakeCard: ShownCard = {
  name: "Earthquake",
  printed_ref: {
    oracle_id: "2c9b5f1a-0000-4000-8000-000000000002",
    face_name: "Earthquake",
  },
};

/** Two teammates at a shared 2 life, each dealt 1 by the same Earthquake: nobody took it alone. */
const teamDeparture: GameRecord["departures"][number] = {
  turn: 9,
  players: [2, 3].map((player) => ({
    player,
    reasons: ["LifeTotal"],
    with_teammate: false,
    place: 2,
    life: 0,
    final_blow: { card: earthquakeCard, controller: 0, cause: "Damage", amount: 2 },
  })),
};

const earthquake: NonNullable<FinishedGame["headline_card"]> = {
  player: 0,
  ...earthquakeCard,
  damage: 2,
};

const team: DerivedViews = {
  game_record: {
    departures: [teamDeparture],
    finished: [
      {
        game_number: 1,
        winners: [0, 1],
        turn: 9,
        departures: [teamDeparture],
        standings: [
          { players: [0, 1], place: 1, won: true, life: 28 },
          { players: [2, 3], place: 2, won: false, life: 0 },
        ],
        top_cards: [earthquake],
        headline_card: earthquake,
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

export function resultDerivedSequences(): { label: string; frames: DerivedViews[] }[] {
  const states: { label: string; derived: DerivedViews }[] = [
    { label: "starting from a running game", derived: {} },
    { label: "starting from a populated result", derived: populated },
    { label: "starting from a team's result", derived: team },
    { label: "starting from a partial result", derived: sparse },
    { label: "starting from an older result", derived: legacy },
  ];
  return states.map(({ label }, offset) => ({
    label,
    frames: states.map((_, index) =>
      structuredClone(states[(offset + index) % states.length].derived)),
  }));
}

/** Strict: a field an adapter drops, renames or sets to `undefined` fails. The running counts
 *  stay in the engine. */
export function expectDerivedResult(state: GameState, expected: DerivedViews, message?: string): void {
  expect(state.derived, message).toStrictEqual(expected);
  expect(state, message).not.toHaveProperty("damage_tally");
  expect(state, message).not.toHaveProperty("loss_notes");
}
