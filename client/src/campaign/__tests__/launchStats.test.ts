import { describe, expect, it } from "vitest";

import { buildCampaignLaunch, isPlayableLaunch } from "../core/launch";
import { collectMatchStats } from "../core/matchStats";
import type { CardCatalog, CampaignDeck } from "../core/deck";
import type { EnemyDeck } from "../core/enemyDeck";

const catalog: CardCatalog = {
  "TST:1": { key: "TST:1", setCode: "TST", name: "Alpha", rarity: "common" },
  "TST:2": { key: "TST:2", setCode: "TST", name: "Beta", rarity: "rare" },
};
const deck: CampaignDeck = {
  id: "d1", name: "D", format: "limited",
  main: { "TST:1": 3, "TST:2": 1, "GONE:9": 2 },
  side: { "TST:1": 1 },
  basics: { Plains: 2, Island: 1, Swamp: 0, Mountain: 0, Forest: 0 },
};
const enemy: EnemyDeck = {
  setCode: "TST", colors: ["W", "U"],
  cards: [{ key: "TST:1", name: "Alpha", rarity: "common" }],
  basics: { Plains: 1, Island: 1, Swamp: 0, Mountain: 0, Forest: 0 },
};

describe("buildCampaignLaunch", () => {
  it("expands copies by name, adds basics, skips unknown keys and leaves the sideboard out", () => {
    const launch = buildCampaignLaunch({ saveId: "s", matchId: "g", difficulty: "Hard", deck, enemy, catalog });
    expect(launch.playerMain.sort()).toEqual(["Alpha", "Alpha", "Alpha", "Beta", "Island", "Plains", "Plains"]);
    expect(launch.opponentMain.sort()).toEqual(["Alpha", "Island", "Plains"]);
    expect(launch.difficulty).toBe("Hard");
  });

  it("flags an empty or missing payload as not playable", () => {
    expect(isPlayableLaunch(undefined)).toBe(false);
    expect(isPlayableLaunch({ saveId: "s", matchId: "g", difficulty: "Medium", playerMain: [], opponentMain: ["A"] })).toBe(false);
    expect(isPlayableLaunch(buildCampaignLaunch({ saveId: "s", matchId: "g", difficulty: "Medium", deck, enemy, catalog }))).toBe(true);
  });
});

describe("collectMatchStats", () => {
  it("counts turns, own spells (big ones apart) and damage taken", () => {
    const stats = collectMatchStats(
      [
        { type: "TurnStarted", data: { player_id: 0, turn_number: 1 } },
        { type: "SpellCast", data: { controller: 0, cast_mana_value: 2 } },
        { type: "SpellCast", data: { controller: 1, cast_mana_value: 7 } },
        { type: "SpellCast", data: { controller: 0, cast_mana_value: 5 } },
        { type: "DamageDealt", data: { target: { Player: 0 }, amount: 3 } },
        { type: "DamageDealt", data: { target: { Player: 1 }, amount: 9 } },
        { type: "DamageDealt", data: { target: { Object: 4 }, amount: 2 } },
        { type: "TurnStarted", data: { player_id: 1, turn_number: 6 } },
        { type: "Other" },
      ],
      0,
      17,
    );
    expect(stats).toEqual({ turns: 6, spellsCast: 2, bigSpellsCast: 1, lifeLost: 3, finalLife: 17 });
  });

  it("returns zeros for a game with no events", () => {
    expect(collectMatchStats([], 0, 20)).toEqual({ turns: 0, spellsCast: 0, bigSpellsCast: 0, lifeLost: 0, finalLife: 20 });
  });
});
