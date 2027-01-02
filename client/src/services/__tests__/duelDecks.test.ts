import { describe, expect, it } from "vitest";

import type { DeckEntry, DeckMap } from "../../hooks/useDecks";
import { duelDeckMatchups, withDuelDeckProducts } from "../duelDecks";
import { preconDisplayName } from "../preconDecks";

function half(name: string, code: string, card: string, overrides: Partial<DeckEntry> = {}): DeckEntry {
  return {
    code,
    name,
    type: "Duel Deck",
    releaseDate: "2007-11-16",
    coveragePct: 100,
    mainBoard: [{ name: card, count: 60 }],
    ...overrides,
  };
}

function names(decks: DeckMap): string[][] {
  return duelDeckMatchups(decks).map(({ halves }) => halves.map(({ deck }) => deck.name));
}

describe("duelDeckMatchups", () => {
  it("pairs the two halves that share a set code and keeps their catalog ids", () => {
    const [matchup, ...rest] = duelDeckMatchups({
      Goblins_DD1: half("Goblins", "DD1", "Mountain"),
      Elves_DD1: half("Elves", "DD1", "Forest"),
    });

    expect(rest).toEqual([]);
    expect(matchup.code).toBe("DD1");
    expect(matchup.halves.map(({ deckId }) => deckId)).toEqual(["Elves_DD1", "Goblins_DD1"]);
  });

  it("counts a foreign-language printing of the same list once, under its plain name", () => {
    // MTGJSON's DD2 shape, in the catalog's own key order: "J" sorts before "_".
    expect(names({
      ChandraJapanese_DD2: half("Chandra Japanese", "DD2", "Mountain"),
      Chandra_DD2: half("Chandra", "DD2", "Mountain"),
      JaceJapanese_DD2: half("Jace Japanese", "DD2", "Island"),
      Jace_DD2: half("Jace", "DD2", "Island"),
    })).toEqual([["Chandra", "Jace"]]);
  });

  it("leaves out a code that does not hold exactly two decks", () => {
    expect(names({
      Lonely_AAA: half("Lonely", "AAA", "Forest"),
      One_BBB: half("One", "BBB", "Forest"),
      Two_BBB: half("Two", "BBB", "Island"),
      Three_BBB: half("Three", "BBB", "Swamp"),
      Kept_CCC: half("Kept", "CCC", "Forest"),
      Too_CCC: half("Too", "CCC", "Island"),
    })).toEqual([["Kept", "Too"]]);
  });

  it("pairs the Magic Online release and ignores other product types", () => {
    expect(names({
      MirrodinPure_TD2: half("Mirrodin Pure", "TD2", "Plains", { type: "MTGO Duel Deck" }),
      NewPhyrexia_TD2: half("New Phyrexia", "TD2", "Swamp", { type: "MTGO Duel Deck" }),
      A_CMD: half("A", "CMD", "Plains", { type: "Commander Deck" }),
      B_CMD: half("B", "CMD", "Swamp", { type: "Commander Deck" }),
    })).toEqual([["Mirrodin Pure", "New Phyrexia"]]);
  });

  it("lists the newest product first", () => {
    const at = (releaseDate: string) => ({ releaseDate });
    expect(names({
      Elves_DD1: half("Elves", "DD1", "Forest", at("2007-11-16")),
      Goblins_DD1: half("Goblins", "DD1", "Mountain", at("2007-11-16")),
      Eldrazi_DDP: half("Eldrazi", "DDP", "Swamp", at("2015-08-28")),
      Zendikar_DDP: half("Zendikar", "DDP", "Plains", at("2015-08-28")),
    })).toEqual([["Eldrazi", "Zendikar"], ["Elves", "Goblins"]]);
  });
});

const set = (code: string, name: string) => ({ code, name, isOnlineOnly: false });

describe("withDuelDeckProducts", () => {
  it("puts the product's published title in each half's listed name and leaves out a half without one", () => {
    const named = withDuelDeckProducts({
      WoodlandWarriors_DDU: half("Woodland Warriors", "DDU", "Forest"),
      IngeniousMachinists_DDU: half("Ingenious Machinists", "DDU", "Island"),
      ChandraJapanese_DD2: half("Chandra Japanese", "DD2", "Mountain"),
      Demonic_DVD: half("Demonic", "DVD", "Swamp"),
      Unlisted_AAA: half("Unlisted", "AAA", "Forest"),
      Commander_DDU: half("Commander", "DDU", "Swamp", { type: "Commander Deck" }),
    }, {
      DDU: set("DDU", "Duel Decks: Elves vs. Inventors"),
      DD2: set("DD2", "Duel Decks: Jace vs. Chandra"),
      DVD: set("DVD", "Duel Decks Anthology: Divine vs. Demonic"),
    });

    expect(Object.values(named).map(preconDisplayName)).toEqual([
      "Elves vs. Inventors - Woodland Warriors (DDU)",
      "Elves vs. Inventors - Ingenious Machinists (DDU)",
      "Jace vs. Chandra - Chandra Japanese (DD2)",
      "Divine vs. Demonic - Demonic (DVD)",
      "Commander (DDU)",
    ]);
    expect(named.WoodlandWarriors_DDU.name).toBe("Woodland Warriors");
  });

  it("leaves out only the Duel Decks without the set list", () => {
    expect(Object.keys(withDuelDeckProducts({
      Elves_DD1: half("Elves", "DD1", "Forest"),
      Commander_DDU: half("Commander", "DDU", "Swamp", { type: "Commander Deck" }),
    }, null))).toEqual(["Commander_DDU"]);
  });
});
