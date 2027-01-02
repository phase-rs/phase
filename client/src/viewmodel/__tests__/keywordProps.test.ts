import { describe, expect, it } from "vitest";

import type { Keyword } from "../../adapter/types";
import { SUPPORTED_LNGS, type SupportedLng } from "../../i18n/resources";
import { usePreferencesStore } from "../../stores/preferencesStore";
import payloadWire from "../../test/fixtures/keyword-payload-wire.json";
import { SHARD_ABBREVIATION } from "../costLabel";
import {
  compareKeywords,
  formatKeywordManaCost,
  getKeywordDetail,
  getKeywordDisplayText,
  getKeywordName,
  getKeywordReminderText,
} from "../keywordProps";

describe("getKeywordName", () => {
  it("returns string keywords with PascalCase splitting", () => {
    expect(getKeywordName("Flying")).toBe("Flying");
    expect(getKeywordName("FirstStrike")).toBe("First Strike");
    expect(getKeywordName("DoubleStrike")).toBe("Double Strike");
    expect(getKeywordName("Deathtouch")).toBe("Deathtouch");
  });

  it("uses name overrides", () => {
    expect(getKeywordName("EtbCounter")).toBe("ETB Counter");
    expect(getKeywordName("LivingWeapon")).toBe("Living Weapon");
    expect(getKeywordName("SplitSecond")).toBe("Split Second");
  });

  it("extracts name from object keywords", () => {
    expect(getKeywordName({ Equip: { type: "Cost", shards: [], generic: 2 } })).toBe("Equip");
    expect(getKeywordName({ Dredge: 3 })).toBe("Dredge");
  });

  it("handles Unknown keyword", () => {
    expect(getKeywordName({ Unknown: "CustomAbility" })).toBe("CustomAbility");
  });

  it("uses variant names for Partner family", () => {
    expect(getKeywordName({ Partner: { type: "Generic" } })).toBe("Partner");
    expect(getKeywordName({ Partner: { type: "With", data: "Shabraz" } })).toBe("Partner");
    expect(getKeywordName({ Partner: { type: "FriendsForever" } })).toBe("Friends Forever");
    expect(getKeywordName({ Partner: { type: "CharacterSelect" } })).toBe("Character Select");
    expect(getKeywordName({ Partner: { type: "DoctorsCompanion" } })).toBe("Doctor's Companion");
    expect(getKeywordName({ Partner: { type: "ChooseABackground" } })).toBe("Choose a Background");
  });

  it("handles Typecycling with subtype", () => {
    expect(getKeywordName({ Typecycling: { cost: { type: "Cost", shards: ["White"], generic: 0 }, subtype: "Plains" } })).toBe("Plainscycling");
  });
});

describe("Replicate keyword payloads", () => {
  it("renders the legacy mana cost and both typed non-mana costs", () => {
    expect(getKeywordDetail({ Replicate: { type: "Cost", shards: ["Red"], generic: 1 } }))
      .toBe("{1}{R}");
    expect(getKeywordDetail({ Replicate: { type: "PayEnergy", amount: 3 } }))
      .toBe("Pay 3 energy");
    expect(getKeywordDetail({
      Replicate: {
        type: "TapOne",
        tap_display: { type: "ControlledSubtype", subtype: "Horror" },
      },
    })).toBe("Tap an untapped Horror you control");
    expect(getKeywordDetail({ Replicate: { type: "TapOne", tap_display: { type: "Creature" } } }))
      .toBe("Tap an untapped creature");
  });
});

describe("getKeywordDetail", () => {
  it("returns null for simple keywords", () => {
    expect(getKeywordDetail("Flying")).toBeNull();
    expect(getKeywordDetail("Haste")).toBeNull();
  });

  it("formats ManaCost params (internally-tagged serde)", () => {
    expect(getKeywordDetail({ Equip: { type: "Cost", shards: ["White"], generic: 2 } })).toBe("{2}{W}");
    expect(getKeywordDetail({ Kicker: { type: "Cost", shards: [], generic: 4 } })).toBe("{4}");
    expect(getKeywordDetail({ Flashback: { type: "Mana", data: { type: "NoCost" } } })).toBe("{0}");
    expect(getKeywordDetail({ Flashback: { type: "Mana", data: { type: "SelfManaCost" } } })).toBe("its mana cost");
  });

  it("formats the mana cost nested in EmergeCost", () => {
    expect(
      getKeywordDetail({
        Emerge: {
          mana_cost: { type: "Cost", shards: ["Black", "Black"], generic: 5 },
          sacrifice_filter: { type: "Typed", type_filters: ["Artifact"] },
        },
      }),
    ).toBe("{5}{B}{B}");
  });

  it("formats u32 params", () => {
    expect(getKeywordDetail({ Dredge: 3 })).toBe("3");
    expect(getKeywordDetail({ Annihilator: 2 })).toBe("2");
  });

  it("formats Crew power from the struct variant", () => {
    expect(
      getKeywordDetail({
        Crew: { power: 4, once_per_turn: { type: "Unlimited" } },
      } as unknown as Keyword),
    ).toBe("4");
  });

  it("formats quantity keyword params", () => {
    expect(getKeywordDetail({ Firebending: 2 })).toBe("2");
    expect(getKeywordDetail({ Firebending: { type: "Fixed", value: 3 } })).toBe("3");
    expect(getKeywordDetail({ Firebending: { type: "Ref", qty: "SelfPower" } })).toBe("X");
    expect(getKeywordDetail({ Mobilize: 2 })).toBe("2");
    expect(getKeywordDetail({ Mobilize: { type: "Fixed", value: 4 } })).toBe("4");
    expect(getKeywordDetail({ Mobilize: { type: "Ref", qty: "SelfPower" } })).toBe("X");
  });

  it("formats Protection variants", () => {
    expect(getKeywordDetail({ Protection: { Color: "Black" } })).toBe("from black");
    expect(getKeywordDetail({ Protection: "Multicolored" })).toBe("from multicolored");
    expect(getKeywordDetail({ Protection: "ChosenColor" })).toBe("from chosen color");
    expect(getKeywordDetail({ Protection: "RingBearers" })).toBe("from Ring-bearers");
    expect(getKeywordDetail({ Protection: "ChosenPlayer" })).toBe("from chosen player");
    expect(getKeywordDetail({ Protection: { CardType: "Instant" } })).toBe("from instants");
    expect(getKeywordDetail({ Protection: { Quality: "Dragons" } })).toBe("from Dragons");
    // A typed quality prints as the noun phrase it was lowered from.
    const typed = (properties: unknown[], type_filters: unknown[], controller: unknown = null) => ({
      Protection: { Filter: { type: "Typed", type_filters, controller, properties } },
    });
    expect(getKeywordDetail(typed([], ["Creature", { Non: { Subtype: "Spirit" } }]))).toBe(
      "from non-Spirit creatures",
    );
    expect(getKeywordDetail(typed([], ["Creature", { Subtype: "God" }]))).toBe(
      "from God creatures",
    );
    expect(
      getKeywordDetail(typed([{ type: "HasSupertype", value: "Legendary" }], ["Creature"])),
    ).toBe("from legendary creatures");
    expect(getKeywordDetail(typed([{ type: "HasSupertype", value: "Snow" }], []))).toBe(
      "from snow",
    );
    // CR 105: colors, negated colors, and negated supertypes print as words.
    expect(
      getKeywordDetail(typed([{ type: "HasColor", color: "White" }], ["Creature"])),
    ).toBe("from white creatures");
    expect(
      getKeywordDetail(
        typed(
          [
            { type: "NotColor", color: "White" },
            { type: "NotSupertype", value: "Legendary" },
          ],
          ["Creature"],
        ),
      ),
    ).toBe("from nonwhite nonlegendary creatures");
    expect(
      getKeywordDetail(typed([{ type: "Not", prop: { type: "HasSupertype", value: "Legendary" } }], ["Creature"])),
    ).toBe("from nonlegendary creatures");
    expect(
      getKeywordDetail(typed([{ type: "Not", prop: { type: "HasColor", color: "Black" } }], ["Creature"])),
    ).toBe("from nonblack creatures");
    // A disjunction prints its members' words.
    expect(
      getKeywordDetail(
        typed(
          [
            {
              type: "AnyOf",
              props: [
                { type: "HasColor", color: "White" },
                { type: "HasColor", color: "Blue" },
              ],
            },
          ],
          ["Creature"],
        ),
      ),
    ).toBe("from white or blue creatures");
    // CR 105: color-count props print as the color-set-size words the parser lowers.
    expect(
      getKeywordDetail(typed([{ type: "ColorCount", comparator: "GE", count: 1 }], ["Creature"])),
    ).toBe("from colored creatures");
    expect(
      getKeywordDetail(typed([{ type: "ColorCount", comparator: "GE", count: 2 }], ["Creature"])),
    ).toBe("from multicolored creatures");
    expect(
      getKeywordDetail(typed([{ type: "ColorCount", comparator: "EQ", count: 1 }], ["Creature"])),
    ).toBe("from monocolored creatures");
    expect(
      getKeywordDetail(typed([{ type: "ColorCount", comparator: "EQ", count: 0 }], ["Creature"])),
    ).toBe("from colorless creatures");
    expect(
      getKeywordDetail(typed([{ type: "ColorCount", comparator: "EQ", count: 3 }], ["Creature"])),
    ).toBe("from 3-colored creatures");
    expect(getKeywordDetail(typed([], ["Creature"], "Opponent"))).toBe(
      "from creatures your opponents control",
    );
    // CR 112.1: spell-scoped qualities print the type word before "spells".
    const onStack = { type: "InZone", zone: "Stack" };
    expect(getKeywordDetail(typed([onStack], []))).toBe("from spells");
    expect(getKeywordDetail(typed([onStack], ["Instant"]))).toBe("from instant spells");
    expect(getKeywordDetail(typed([onStack], ["Sorcery"]))).toBe("from sorcery spells");
    expect(
      getKeywordDetail(typed([onStack, { type: "ColorCount", comparator: "GE", count: 1 }], [])),
    ).toBe("from colored spells");
    const cast = { type: "CastThisTurn" };
    expect(getKeywordDetail(typed([cast], ["Permanent"]))).toBe(
      "from permanents that were cast this turn",
    );
    // A caster-scoped form has no printed form here.
    expect(getKeywordDetail(typed([{ ...cast, caster: "You" }], ["Permanent"]))).toBe("");
    // A mana-value filter has no printed form here.
    expect(
      getKeywordDetail(
        typed([{ type: "Cmc", comparator: "LE", value: { type: "Fixed", value: 3 } }], []),
      ),
    ).toBe("");
    // An unprintable property makes the whole filter print nothing.
    expect(
      getKeywordDetail(
        typed(
          [
            { type: "HasColor", color: "White" },
            { type: "Cmc", comparator: "LE", value: { type: "Fixed", value: 3 } },
          ],
          ["Creature"],
        ),
      ),
    ).toBe("");
    // Negation only has a printed form over a supertype or color.
    expect(
      getKeywordDetail(
        typed(
          [
            {
              type: "Not",
              prop: { type: "Cmc", comparator: "LE", value: { type: "Fixed", value: 3 } },
            },
          ],
          ["Creature"],
        ),
      ),
    ).toBe("");
    // A disjunction with one unprintable member has no printed form.
    expect(
      getKeywordDetail(
        typed(
          [
            {
              type: "AnyOf",
              props: [
                { type: "HasColor", color: "White" },
                { type: "Cmc", comparator: "LE", value: { type: "Fixed", value: 3 } },
              ],
            },
          ],
          ["Creature"],
        ),
      ),
    ).toBe("");
    // A type line with no single printed word (an AnyOf member) is not dropped:
    // the Rust renderer prints the bare keyword for the same filter.
    expect(
      getKeywordDetail(
        typed([{ type: "HasSupertype", value: "Legendary" }], [{ AnyOf: ["Artifact", "Creature"] }]),
      ),
    ).toBe("");
    // A malformed type-filter entry prints nothing instead of throwing.
    expect(getKeywordDetail(typed([], [null]))).toBe("");
    // An empty AnyOf property has no word.
    expect(getKeywordDetail(typed([{ type: "AnyOf", props: [] }], ["Creature"]))).toBe("");
    // Only the color-count shapes the parser lowers have a printed form.
    expect(
      getKeywordDetail(typed([{ type: "ColorCount", comparator: "LE", count: 1 }], ["Creature"])),
    ).toBe("");
    expect(
      getKeywordDetail(typed([{ type: "ColorCount", comparator: "EQ", count: 5 }], ["Creature"])),
    ).toBe("from 5-colored creatures");
    expect(
      getKeywordDetail(typed([{ type: "ColorCount", comparator: "NE", count: 0 }], ["Creature"])),
    ).toBe("");
  });

  it.each([
    ["Angelic Curator", "artifacts"],
    ["Banescale Serpent", "instants"],
    ["Baneslayer Angel", "demons"],
    ["Sword of Wealth and Power", "sorceries"],
    ["Nath's Buffoon", "elves"],
    ["Taught by Bruce Tarl", "oxen"],
    ["Azorius First-Wing", "enchantments"],
    ["Horizon Drake", "lands"],
    ["Greensleeves, Maro-Sorcerer", "planeswalkers"],
    ["The Multifaceted Phyrexian", "elk"],
    ["Shoreline Raider", "kavu"],
    ["Kitsune Riftwalker", "arcane"],
    ["Collectigull", "common"],
    ["Tsabo Tavoc", "legendary creatures"],
    ["Notorious Sliver War", "creatures with two or more creature types"],
    ["Crypsis", "creatures your opponents control"],
    ["Earnest Fellowship", "each of its colors"],
  ] as const)("prints %s's Protection from %s as the engine provides it", (_cardName, value) => {
    expect(getKeywordDetail({ Protection: { CardType: value } })).toBe(`from ${value}`);
    expect(getKeywordDisplayText({ Protection: { CardType: value } })).toBe(`Protection from ${value}`);
  });

  it.each([
    ["artifact", "artifacts"],
    ["creature", "creatures"],
    ["enchantment", "enchantments"],
    ["instant", "instants"],
    ["sorcery", "sorceries"],
    ["planeswalker", "planeswalkers"],
    ["land", "lands"],
  ] as const)("pluralizes the chosen card type %s to %s", (singular, plural) => {
    expect(getKeywordDetail({ Protection: { CardType: singular } })).toBe(`from ${plural}`);
    expect(getKeywordDisplayText({ Protection: { CardType: singular } })).toBe(`Protection from ${plural}`);
  });

  it.each(SUPPORTED_LNGS)("localizes typed protection grammar with the real %s catalog", (language) => {
    // Ronom Hulk: "Protection from snow".
    // No printed fixture uses these AnyOf/controller payloads: they exercise
    // display building blocks, not newly supported cards. Nearest color route:
    // Sword of Truth and Justice, "Equipped creature gets +2/+2 and has
    // protection from white and from blue." That is two separate protections,
    // not AnyOf (CR 702.16g).
    const expected: Record<SupportedLng, readonly [string, string, string, string]> = {
      en: ["from snow", "from white or blue creatures", "from creatures you control", "from creatures your opponents control"],
      es: ["contra snow", "contra white o blue creatures", "contra creatures que controlas", "contra creatures que controlan tus oponentes"],
      fr: ["contre snow", "contre white ou blue creatures", "contre creatures que vous contrôlez", "contre creatures que vos adversaires contrôlent"],
      de: ["vor snow", "vor white oder blue creatures", "vor creatures, die du kontrollierst", "vor creatures, die deine Gegner kontrollieren"],
      it: ["da snow", "da white o blue creatures", "da creatures che controlli", "da creatures che i tuoi avversari controllano"],
      pt: ["contra snow", "contra white ou blue creatures", "contra creatures que você controla", "contra creatures que seus oponentes controlam"],
      pl: ["przed snow", "przed white lub blue creatures", "przed creatures pod twoją kontrolą", "przed creatures pod kontrolą twoich przeciwników"],
      ja: ["snowからの", "whiteまたはblue creaturesからの", "あなたがコントロールするcreaturesからの", "対戦相手がコントロールするcreaturesからの"],
      zh: ["反snow", "反white或blue creatures", "反由你操控的creatures", "反由对手操控的creatures"],
    };
    const typed = (properties: unknown[], type_filters: unknown[], controller: unknown = null) => ({
      Protection: { Filter: { type: "Typed", type_filters, controller, properties } },
    });
    const previous = usePreferencesStore.getState().language;
    try {
      usePreferencesStore.getState().setLanguage(language);
      const [snow, colors, yours, opponents] = expected[language];
      expect(getKeywordDetail(typed([{ type: "HasSupertype", value: "Snow" }], []))).toBe(snow);
      expect(getKeywordDetail(typed([{
        type: "AnyOf",
        props: [{ type: "HasColor", color: "White" }, { type: "HasColor", color: "Blue" }],
      }], ["Creature"]))).toBe(colors);
      expect(getKeywordDetail(typed([], ["Creature"], "You"))).toBe(yours);
      expect(getKeywordDetail(typed([], ["Creature"], "Opponent"))).toBe(opponents);
      expect(getKeywordDetail(typed([], [], "You"))).toBe("");
      expect(getKeywordDetail(typed([], [], "Opponent"))).toBe("");
      expect(getKeywordDetail(typed([], [], null))).toBe("");
      expect(getKeywordDetail(typed([], ["Creature"], "Controller"))).toBe("");
      expect(getKeywordDetail(typed([{ type: "Cmc", comparator: "LE", value: { type: "Fixed", value: 3 } }], []))).toBe("");
      expect(getKeywordDetail(typed([], [null]))).toBe("");
      expect(getKeywordDetail(typed([{
        type: "AnyOf",
        props: [{ type: "HasColor", color: "White" }, { type: "Tapped" }],
      }], ["Creature"]))).toBe("");
    } finally {
      usePreferencesStore.getState().setLanguage(previous);
    }
  });

  it("formats Ward variants (adjacently-tagged serde)", () => {
    expect(getKeywordDetail({ Ward: { type: "Mana", data: { type: "Cost", shards: [], generic: 2 } } })).toBe("{2}");
    expect(getKeywordDetail({ Ward: { type: "PayLife", data: 3 } })).toBe("pay 3 life");
    expect(getKeywordDetail({ Ward: { type: "Discard", data: { count: 1, filter: null, selection: "Chosen" } } })).toBe("discard a card");
    expect(getKeywordDetail({ Ward: { type: "Sacrifice", data: { count: 1, filter: { type: "Any" } } } })).toBe("sacrifice a permanent");
    expect(getKeywordDetail({ Ward: { type: "Sacrifice", data: { count: 2, filter: { type: "Any" } } } })).toBe("sacrifice 2 permanents");
    expect(getKeywordDetail({ Ward: { type: "Sacrifice", data: { count: 1, filter: { type: "Typed", type_filters: ["Creature"] } } } })).toBe("");
    expect(getKeywordDetail({ Ward: { type: "Waterbend", data: { type: "Cost", shards: [], generic: 4 } } })).toBe("waterbend {4}");
  });

  it("formats EtbCounter", () => {
    expect(getKeywordDetail({ EtbCounter: { counter_type: "P1P1", count: 3 } })).toBe("enters with 3 +1/+1 counters");
    expect(getKeywordDetail({ EtbCounter: { counter_type: "lore", count: 1 } })).toBe("enters with 1 lore counter");
  });

  it("formats Partner", () => {
    expect(getKeywordDetail({ Partner: { type: "With", data: "Brallin, Skyshark Rider" } })).toBe("with Brallin, Skyshark Rider");
    expect(getKeywordDetail({ Partner: { type: "Generic" } })).toBeNull();
    expect(getKeywordDetail({ Partner: { type: "FriendsForever" } })).toBeNull();
    expect(getKeywordDetail({ Partner: { type: "DoctorsCompanion" } })).toBeNull();
    expect(getKeywordDetail({ Partner: { type: "ChooseABackground" } })).toBeNull();
    expect(getKeywordDetail({ Partner: { type: "CharacterSelect" } })).toBeNull();
  });

  it("returns null for Enchant and Companion", () => {
    expect(getKeywordDetail({ Enchant: { type: "Creature" } })).toBeNull();
    expect(getKeywordDetail({ Companion: { type: "Singleton" } })).toBeNull();
  });
});

describe("getKeywordDetail for object-shaped numeric keywords", () => {
  it("prints the number or X for Bloodthirst, never an object", () => {
    expect(getKeywordDetail({ Bloodthirst: { type: "Fixed", data: 2 } })).toBe("2");
    expect(getKeywordDetail({ Bloodthirst: { type: "X" } })).toBe("X");
  });

  it("formats Devour's simple qualities and leaves compound filters unnamed", () => {
    expect(getKeywordDetail({ Devour: { n: 2, quality: "Creature" } })).toBe("2");
    expect(getKeywordDetail({ Devour: { n: 1, quality: { Subtype: "Goblin" } } })).toBe("Goblin 1");
    expect(getKeywordDetail({ Devour: { n: 2, quality: { Non: "Artifact" } } })).toBe("nonartifact 2");
    expect(getKeywordDetail({ Devour: { n: 2, quality: { Non: { Subtype: "Food" } } } })).toBe("non-Food 2");
    expect(getKeywordDetail({ Devour: { n: 2, quality: { AnyOf: ["Artifact", "Land"] } } })).toBe("2");
    expect(getKeywordDetail({ Devour: { n: 2, quality: "Any" } })).toBe("2");
    expect(getKeywordDetail({ Devour: 2 })).toBe("2");
  });

  it("prints the number for the later u32 keywords", () => {
    for (const name of ["Afflict", "StartingIntensity", "Frenzy", "Ripple", "Teamwork", "Casualty", "Discover"]) {
      expect(getKeywordDetail({ [name]: 3 })).toBe("3");
    }
  });

  it("renders Hexproof from through the protection wording and string payloads as text", () => {
    expect(getKeywordDetail({ HexproofFrom: { type: "Color", data: "Blue" } })).toBe("from blue");
    expect(getKeywordDetail({ HexproofFrom: { type: "ChosenColor" } })).toBe("from chosen color");
    expect(getKeywordDetail({ Offering: "Goblin" })).toBe("Goblin");
    expect(getKeywordDetail({ Champion: "Elf" })).toBe("Elf");
    expect(getKeywordDetail({ BandsWithOther: "Legend" })).toBe("Legend");
  });
});

describe("getKeywordDisplayText", () => {
  it("combines name and detail", () => {
    expect(getKeywordDisplayText({ Equip: { type: "Cost", shards: [], generic: 3 } })).toBe("Equip {3}");
    expect(getKeywordDisplayText({ Protection: { Color: "Red" } })).toBe("Protection from red");
    expect(
      getKeywordDisplayText({
        Crew: { power: 3, once_per_turn: { type: "Unlimited" } },
      } as unknown as Keyword),
    ).toBe("Crew 3");
    expect(getKeywordDisplayText({ Firebending: { type: "Fixed", value: 2 } })).toBe("Firebending 2");
  });

  it.each([
    { card: "Feasting Hobbit", quality: { Subtype: "Food" }, n: 3, text: "Devour Food 3" },
    { card: "Caprichrome", quality: "Artifact", n: 1, text: "Devour artifact 1" },
    { card: "Mycoloth", quality: "Creature", n: 2, text: "Devour 2" },
  ])("renders $card's $text as printed", ({ quality, n, text }) => {
    expect(getKeywordDisplayText({ Devour: { n, quality } })).toBe(text);
  });

  it.each<{ keyword: Keyword; text: string }>([
    { keyword: { HexproofFrom: { type: "CardType", data: "instants" } }, text: "Hexproof from instants" },
    { keyword: { HexproofFrom: { type: "Color", data: "Black" } }, text: "Hexproof from black" },
    { keyword: { HexproofFrom: { type: "Color", data: "White" } }, text: "Hexproof from white" },
    { keyword: { HexproofFrom: { type: "CardType", data: "Planeswalkers" } }, text: "Hexproof from planeswalkers" },
    { keyword: { HexproofFrom: { type: "ChosenColor" } }, text: "Hexproof from chosen color" },
    { keyword: { HexproofFrom: { type: "CardType", data: "" } }, text: "Hexproof From" },
  ])("renders $text without changing the printed/granted name", ({ keyword, text }) => {
    expect(getKeywordDisplayText(keyword)).toBe(text);
    expect(getKeywordName(keyword)).toBe("Hexproof From");
  });

  it("returns just name for simple keywords", () => {
    expect(getKeywordDisplayText("Flying")).toBe("Flying");
    expect(getKeywordDisplayText("FirstStrike")).toBe("First Strike");
  });
});

describe("getKeywordReminderText", () => {
  it("returns reminder text for simple keywords", () => {
    expect(getKeywordReminderText("Flying")).toContain("creatures with flying or reach");
  });

  it("returns reminder text by keyword name for parameterized keywords", () => {
    expect(getKeywordReminderText({ Ward: { type: "Mana", data: { type: "Cost", shards: [], generic: 2 } } })).toContain("ward cost");
    expect(getKeywordReminderText({ Protection: { Color: "Red" } })).toContain("stated quality");
    expect(
      getKeywordReminderText({
        Crew: { power: 3, once_per_turn: { type: "Unlimited" } },
      } as unknown as Keyword),
    ).toContain("crew value");
    // CR 702.82a: the counters go by the number sacrificed, not by their power.
    for (const devour of [{ n: 2, quality: "Creature" }, { n: 3, quality: { Subtype: "Food" } }]) {
      const reminder = getKeywordReminderText({ Devour: devour });
      // CR 702.82c: a stated quality replaces creatures as what may be sacrificed.
      expect(reminder).toContain("permanents with the stated quality (creatures if no quality is stated)");
      expect(reminder).toContain("stated number of +1/+1 counters for each one sacrificed");
      expect(reminder).not.toContain("power");
    }
  });

  it("returns null when no reminder text is defined", () => {
    expect(getKeywordReminderText({ Unknown: "CustomAbility" })).toBeNull();
  });
});

describe("compareKeywords", () => {
  it("sorts combat keywords first", () => {
    const keywords: Keyword[] = ["Haste", "Deathtouch", "Flying"];
    const sorted = keywords.sort(compareKeywords);
    expect(sorted.map((k) => getKeywordName(k))).toEqual(["Flying", "Deathtouch", "Haste"]);
  });

  it("sorts non-priority keywords alphabetically", () => {
    const keywords: Keyword[] = ["Prowess", "Changeling", "Ascend"];
    const sorted = keywords.sort(compareKeywords);
    expect(sorted.map((k) => getKeywordName(k))).toEqual(["Ascend", "Changeling", "Prowess"]);
  });
});

describe("formatKeywordManaCost", () => {
  it("formats generic-only cost", () => {
    expect(formatKeywordManaCost({ type: "Cost", shards: [], generic: 3 })).toBe("{3}");
  });

  it("formats shards-only cost", () => {
    expect(formatKeywordManaCost({ type: "Cost", shards: ["White", "Blue"], generic: 0 })).toBe("{W}{U}");
  });

  it("formats mixed cost", () => {
    expect(formatKeywordManaCost({ type: "Cost", shards: ["Red"], generic: 2 })).toBe("{2}{R}");
  });

  it("formats NoCost", () => {
    expect(formatKeywordManaCost({ type: "NoCost" })).toBe("{0}");
  });

  it("formats the self-referential placeholders", () => {
    expect(formatKeywordManaCost({ type: "SelfManaCost" })).toBe("its mana cost");
    expect(formatKeywordManaCost({ type: "SelfManaValue" })).toBe("its mana value");
    expect(formatKeywordManaCost({ type: "SelfManaCostReduced", reduction: 2 })).toBe(
      "its mana cost reduced by {2}",
    );
  });

  it("formats hybrid shards", () => {
    expect(formatKeywordManaCost({ type: "Cost", shards: ["WhiteBlue"], generic: 0 })).toBe("{W/U}");
  });
});

/**
 * Driven by `keyword-payload-wire.json`, which the engine writes from its own
 * serializer (`keyword_payload_wire_golden_matches_the_client_fixture` in
 * crates/phase-parser/src/parser/oracle_keyword.rs fails when it drifts). Hand-written
 * payloads here once used a shape the engine never emits.
 */
describe("keyword detail over the engine's keyword payload golden", () => {
  type CostPayload = { type: "Cost"; shards: string[]; generic: number };
  const wire = payloadWire as unknown as {
    samples: Keyword[];
    parsed_ward: Record<string, Keyword>;
    parsed_ward_discard: Record<string, Keyword>;
  };
  const samples = wire.samples;
  const keyOf = (kw: Keyword) => Object.keys(kw)[0];
  const payloadOf = (kw: Keyword) => (kw as Record<string, unknown>)[keyOf(kw)];

  function manaCostsIn(node: unknown): CostPayload[] {
    if (Array.isArray(node)) return node.flatMap(manaCostsIn);
    if (!node || typeof node !== "object") return [];
    const obj = node as Record<string, unknown>;
    if (obj.type === "Cost" && Array.isArray(obj.shards) && typeof obj.generic === "number") {
      return [obj as CostPayload];
    }
    return Object.values(obj).flatMap(manaCostsIn);
  }

  const pips = (c: CostPayload) =>
    (c.generic ? `{${c.generic}}` : "") + c.shards.map((s) => `{${SHARD_ABBREVIATION[s]}}`).join("");

  const manaBearing = samples.filter((kw) => manaCostsIn(payloadOf(kw)).length > 0);

  it("reaches every mana-cost-bearing Keyword variant", () => {
    // 40 bare ManaCost + 10 Mana/NonMana wrappers + 9 structs with a cost field
    // + Disguise + Ward + 2 AbilityCost keywords.
    expect(new Set(manaBearing.map(keyOf)).size).toBe(63);
  });

  it("renders every sample's mana cost in its detail", () => {
    const failures = manaBearing.flatMap((kw) => {
      const detail = getKeywordDetail(kw) ?? "";
      return manaCostsIn(payloadOf(kw))
        .map(pips)
        .filter((p) => !detail.includes(p))
        .map((p) => `${keyOf(kw)}: ${JSON.stringify(detail)} lacks ${p}`);
    });
    expect(failures).toEqual([]);
  });

  it("renders the count-bearing and compound forms as printed", () => {
    const detailOf = (key: string, pick: (kw: Keyword) => boolean = () => true) => {
      const kw = samples.find((s) => keyOf(s) === key && pick(s));
      expect(kw, key).toBeDefined();
      return getKeywordDisplayText(kw!);
    };
    const isType = (type: string) => (kw: Keyword) =>
      (payloadOf(kw) as { type?: string }).type === type;
    const suspends = (type: string) => (kw: Keyword) =>
      (payloadOf(kw) as { count: { type: string } }).count.type === type;
    expect(detailOf("Suspend", suspends("Fixed"))).toBe("Suspend 2—{1}{R}");
    expect(detailOf("Suspend", suspends("X"))).toBe("Suspend X—{3}{X}{R}");
    expect(detailOf("Awaken")).toBe("Awaken 4—{5}{W}{W}{W}");
    expect(detailOf("Reinforce")).toBe("Reinforce 3—{2}{G}");
    expect(detailOf("Impending")).toBe("Impending 4—{2}{W}");
    expect(detailOf("Splice")).toBe("Splice onto Arcane {1}{U}");
    expect(detailOf("Prototype")).toBe("Prototype {1}{U} — 2/3");
    expect(detailOf("Devour")).toBe("Devour artifact 3");
    expect(detailOf("Ward", isType("Compound"))).toBe("Ward {2}, pay 2 life");
    expect(detailOf("Ward", isType("Waterbend"))).toBe("Ward waterbend {4}");
    expect(detailOf("Blitz", isType("NonMana"))).toBe("Blitz Pay 3 life");
    expect(detailOf("Blitz", isType("Mana"))).toBe("Blitz {2}{R}");
    expect(detailOf("Entwine", isType("NonMana"))).toBe("Entwine Pay 3 life");
    expect(detailOf("Entwine", isType("Mana"))).toBe("Entwine {2}{R}");
    expect(detailOf("Morph", isType("NonMana"))).toBe("Morph Pay 3 life");
    expect(detailOf("Morph", isType("Mana"))).toBe("Morph {2}{R}");
    expect(detailOf("Foretell", isType("SelfManaCostReduced"))).toBe(
      "Foretell its mana cost reduced by {2}",
    );
  });

  it("renders a Sacrifice-based Entwine cost (Solar Tide: “Entwine—Sacrifice two lands.”)", () => {
    expect(
      getKeywordDisplayText({
        Entwine: {
          type: "NonMana",
          data: {
            type: "Sacrifice",
            count: 2,
            target: { type: "Typed", type_filters: ["Land"], controller: null, properties: [] },
          },
        },
      }),
    ).toBe("Entwine Sacrifice 2 lands");
    expect(
      getKeywordDisplayText({
        Entwine: {
          type: "NonMana",
          data: { type: "Sacrifice", count: 1, target: { type: "Any" } },
        },
      }),
    ).toBe("Entwine Sacrifice a permanent");
  });

  it("omits keyword detail when a sacrifice target has unrenderable subtype restrictions (Lava Dart, Walk the Aeons)", () => {
    // Lava Dart: Flashback—Sacrifice a Mountain.
    expect(
      getKeywordDisplayText({
        Flashback: {
          type: "NonMana",
          data: {
            type: "Sacrifice",
            count: 1,
            target: { type: "Typed", type_filters: [{ Subtype: "Mountain" }] },
          },
        },
      }),
    ).toBe("Flashback");

    // Walk the Aeons: Buyback—Sacrifice three Islands.
    expect(
      getKeywordDisplayText({
        Buyback: {
          type: "NonMana",
          data: {
            type: "Sacrifice",
            count: 3,
            target: { type: "Typed", type_filters: [{ Subtype: "Island" }] },
          },
        },
      }),
    ).toBe("Buyback");
  });

  it("omits compound Ward detail when a filtered sacrifice leg cannot render", () => {
    expect(getKeywordDisplayText({
      Ward: {
        type: "Compound",
        data: [
          { type: "Mana", data: { type: "Cost", shards: [], generic: 2 } },
          { type: "Sacrifice", data: { count: 1, filter: { type: "Typed", type_filters: ["Creature"] } } },
        ],
      },
    })).toBe("Ward");
  });

  // CR 702.21a: every leg of a compound ward is paid, so the detail is all the
  // legs or none of them. Oracle text → engine parser → serde → this formatter.
  it("renders a parsed compound ward only when every leg renders", () => {
    const parsed = (oracle: string) => {
      const kw = wire.parsed_ward[oracle];
      expect(kw, oracle).toBeDefined();
      return getKeywordDisplayText(kw);
    };
    expect(Object.keys(wire.parsed_ward)).toHaveLength(3);
    expect({
      supported: parsed("Ward—{2}, Pay 2 life."),
      lifeEqualToPower: parsed("Ward—{2}, Pay life equal to this creature's power."),
      playerCounters: parsed("Ward—{1}, Get a poison counter."),
    }).toEqual({
      supported: "Ward {2}, pay 2 life",
      lifeEqualToPower: "Ward",
      playerCounters: "Ward",
    });
  });

  // CR 702.21a + CR 701.9: the count and random-selection axes of a discard ward
  // cost reach the display; a card-type-filtered discard shows no detail rather
  // than a misleading "discard a card". Oracle text → engine parser → serde →
  // this formatter.
  it("renders a parsed discard ward with its count and selection", () => {
    const parsed = (oracle: string) => {
      const kw = wire.parsed_ward_discard[oracle];
      expect(kw, oracle).toBeDefined();
      return getKeywordDisplayText(kw);
    };
    expect(Object.keys(wire.parsed_ward_discard)).toHaveLength(4);
    expect({
      plain: parsed("Ward—Discard a card."),
      random: parsed("Ward—Discard a card at random."),
      counted: parsed("Ward—Discard two cards."),
      filtered: parsed("Ward—Discard an enchantment, instant, or sorcery card."),
    }).toEqual({
      plain: "Ward discard a card",
      random: "Ward discard a card at random",
      counted: "Ward discard 2 cards",
      filtered: "Ward",
    });
  });
});

describe("keyword AbilityCost detail", () => {
  const upkeep = (costs: unknown[]): Keyword => ({
    CumulativeUpkeep: { type: "Composite", costs },
  });
  const mana = { type: "Mana", cost: { type: "Cost", shards: ["Green"], generic: 1 } };
  const payLife = { type: "PayLife", amount: { type: "Fixed", value: 3 } };
  // Aboroth's cost shape, which has no client rendering.
  const effectCost = { type: "EffectCost", effect: { type: "PutCounter" } };
  const sacrificeLand = {
    type: "Sacrifice",
    target: { type: "Typed", type_filters: ["Land"] },
    count: 1,
  };

  it("joins a composite whose every sub-cost renders", () => {
    expect(getKeywordDetail(upkeep([mana, payLife]))).toBe("{1}{G}, Pay 3 life");
    expect(
      getKeywordDetail({ Flashback: { type: "NonMana", data: { type: "Composite", costs: [mana, payLife] } } }),
    ).toBe("{1}{G}, Pay 3 life");
    expect(
      getKeywordDetail({ Blitz: { type: "NonMana", data: { type: "Composite", costs: [mana, payLife] } } }),
    ).toBe("{1}{G}, Pay 3 life");
    expect(
      getKeywordDetail({ Morph: { type: "NonMana", data: { type: "Composite", costs: [mana, payLife] } } }),
    ).toBe("{1}{G}, Pay 3 life");
  });

  it("shows no detail when any sub-cost cannot render", () => {
    expect({
      upkeep: getKeywordDetail(upkeep([mana, effectCost])),
      flashback: getKeywordDetail({
        Flashback: { type: "NonMana", data: { type: "Composite", costs: [mana, effectCost] } },
      }),
      bare: getKeywordDetail({ CumulativeUpkeep: effectCost }),
    }).toEqual({ upkeep: null, flashback: null, bare: null });
  });

  it("shows a sacrifice cost with its subject", () => {
    // A sacrifice cost now names what and how many permanents to sacrifice,
    // so a composite/one-of containing it renders fully instead of dropping
    // to null and hiding a mandatory cost (Solar Tide: "Entwine—Sacrifice
    // two lands.").
    expect({
      bare: getKeywordDetail({ CumulativeUpkeep: sacrificeLand }),
      composite: getKeywordDetail(upkeep([mana, sacrificeLand])),
      flashback: getKeywordDetail({
        Flashback: { type: "NonMana", data: { type: "OneOf", costs: [mana, sacrificeLand] } },
      }),
    }).toEqual({
      bare: "Sacrifice a land",
      composite: "{1}{G}, Sacrifice a land",
      flashback: "{1}{G} or Sacrifice a land",
    });
    expect(getKeywordDisplayText({ CumulativeUpkeep: sacrificeLand })).toBe(
      "Cumulative Upkeep Sacrifice a land",
    );
  });
});
