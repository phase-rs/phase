/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { printingsFixtureBody, printingsFixtureWidth } from "../src/services/__tests__/printingsFixture.ts";

const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: Record<string, unknown> };
};

// The shard prefix width this build declares; the printings route serves the
// full catalog and every shard of that width from one map.
const width = printingsFixtureWidth(JSON.parse(readFileSync(new URL("../../data-files.json", import.meta.url), "utf8")));

// Exact Scryfall rows and Oracle text from the local card exports.
const cards = [
  {
    recipe: "fracture", name: "Emrakul, the Exigent Doom", oracle: "4421ab7d-6d9b-4edd-b5a0-53a8ed84da6f",
    printingId: "be305eb6-13b6-4b5d-9ca0-2dd4cafd0ac7", set: "fra", number: "413", finishes: ["foil"],
    promoTypes: ["fracturefoil", "japanshowcase"], games: ["paper", "mtgo"],
    revision: "1790137202", typeLine: "Legendary Creature — Eldrazi",
    setName: "Reality Fracture", releasedAt: "2026-10-02", borderColor: "black",
    frameEffects: ["legendary", "showcase", "inverted"], fullArt: true,
    canonicalImage: "https://cards.scryfall.io/normal/front/c/3/c3ff8dd3-88a8-49dc-a59b-e2748680623c.jpg?1790829846",
    mana: "{10}", cmc: 10, colors: [],
    colorIdentity: [], keywords: ["Flying", "Trample", "Ward"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Eldrazi"]},
    manaCost: {"type": "Cost", "shards": [], "generic": 10},
    power: 12, toughness: 12,
    text: "When you cast this spell, untap all lands you control.\nFlying, trample\nWard—Sacrifice three permanents.\n{3}, Exile this card from your hand: Target land gains \"{T}: Add {C}{C}\" until this card is cast from exile. You may cast this card for as long as it remains exiled.",
    layers: ["fracture-lines", "fracture-facets", "fracture-spark", "fracture-bloom"],
  },
  {
    recipe: "galaxy", name: "Hallowed Fountain", oracle: "f1750962-a87c-49f6-b731-02ae971ac6ea",
    printingId: "4a3a4070-18e8-4f5e-bf64-a191ddf3210e", set: "unf", number: "528", finishes: ["foil"],
    promoTypes: ["galaxyfoil", "boosterfun"], games: ["paper"],
    revision: "1783920341", typeLine: "Land — Plains Island",
    setName: "Unfinity", releasedAt: "2022-10-07", borderColor: "borderless",
    frameEffects: ["inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/b/7/b7285986-7e08-4969-86ef-452dc5bfdd9f.jpg?1784036830",
    mana: "", cmc: 0, colors: [],
    colorIdentity: ["U", "W"], keywords: [],
    cardType: {"supertypes": [], "core_types": ["Land"], "subtypes": ["Plains", "Island"]},
    manaCost: {"type": "NoCost"},
    power: null, toughness: null,
    text: "({T}: Add {W} or {U}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.",
    layers: ["galaxy-tint", "galaxy-stars-a", "galaxy-stars-b", "galaxy-flare", "galaxy-bloom"],
  },
  {
    recipe: "etched", name: "Grand Abolisher", oracle: "c749f23c-40c0-4159-b84c-a70cbb062c14",
    printingId: "565b0c50-4754-4867-a38d-e7d6b6475793", set: "cmm", number: "460", finishes: ["etched"],
    promoTypes: ["boosterfun"], games: ["paper", "mtgo"],
    revision: "1783915574", typeLine: "Creature — Human Cleric",
    setName: "Commander Masters", releasedAt: "2023-08-04", borderColor: "black",
    frameEffects: ["inverted", "etched"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/e/e/ee793ed2-7d59-4640-8868-ad486600df2c.jpg?1783912003",
    mana: "{W}{W}", cmc: 2, colors: ["W"],
    colorIdentity: ["W"], keywords: [],
    cardType: {"supertypes": [], "core_types": ["Creature"], "subtypes": ["Human", "Cleric"]},
    manaCost: {"type": "Cost", "shards": ["White", "White"], "generic": 0},
    power: 2, toughness: 2,
    text: "During your turn, your opponents can't cast spells or activate abilities of artifacts, creatures, or enchantments.",
    layers: ["etched-matte", "etched-frost", "etched-metal", "etched-glitter", "etched-bloom"],
  },
  {
    recipe: "standard", name: "Mox Opal", oracle: "de2440de-e948-4811-903c-0bbe376ff64d",
    printingId: "56001a36-126b-4c08-af98-a6cc4d84210e", set: "2xm", number: "275", finishes: ["nonfoil", "foil"],
    promoTypes: [], games: ["paper", "mtgo"],
    revision: "1783930101", typeLine: "Legendary Artifact",
    setName: "Double Masters", releasedAt: "2020-08-07", borderColor: "black",
    frameEffects: ["legendary"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/5/6/56001a36-126b-4c08-af98-a6cc4d84210e.jpg?1783930101",
    mana: "{0}", cmc: 0, colors: [],
    colorIdentity: [], keywords: ["Metalcraft"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Artifact"], "subtypes": []},
    manaCost: {"type": "Cost", "shards": [], "generic": 0},
    power: null, toughness: null,
    text: "Metalcraft — {T}: Add one mana of any color. Activate only if you control three or more artifacts.",
    layers: [],
  },
  {
    recipe: "surge", name: "Squall, SeeD Mercenary", oracle: "e2348e0e-eeca-47b5-9417-bf4470ec29bb",
    printingId: "51df7137-8bfc-4140-b436-88834bd78b73", set: "fin", number: "547", finishes: ["foil"],
    promoTypes: ["surgefoil", "universesbeyond", "boosterfun", "ffviii"], games: ["paper", "mtgo"],
    revision: "1783906439", typeLine: "Legendary Creature — Human Knight Mercenary",
    setName: "Final Fantasy", releasedAt: "2025-06-13", borderColor: "borderless",
    frameEffects: ["legendary", "inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/c/c/cc4e5234-fb41-48f7-91f4-039710542bc3.jpg?1783906563",
    mana: "{2}{W}{B}", cmc: 4, colors: ["B", "W"],
    colorIdentity: ["B", "W"], keywords: ["Rough Divide"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Human", "Knight", "Mercenary"]},
    manaCost: {"type": "Cost", "shards": ["White", "Black"], "generic": 2},
    power: 3, toughness: 4,
    text: "Rough Divide — Whenever a creature you control attacks alone, it gains double strike until end of turn.\nWhenever Squall deals combat damage to a player, return target permanent card with mana value 3 or less from your graveyard to the battlefield.",
    layers: ["surge-strokes", "surge-patch-3"],
  },
  {
    recipe: "retro", name: "Sol Ring", oracle: "6ad8011d-3471-4369-9d68-b264cc027487",
    printingId: "5b9fe249-9bda-462b-922c-f01c904c233a", set: "sld", number: "1664", finishes: ["nonfoil", "foil"],
    promoTypes: [], games: ["paper"],
    revision: "1783910871", typeLine: "Artifact",
    setName: "Secret Lair Drop", releasedAt: "2024-07-29", borderColor: "black",
    frameEffects: [], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/f/c/fc817e07-c1f3-469f-9cf7-0945dea7400f.jpg?1793021181",
    mana: "{1}", cmc: 1.0, colors: [],
    colorIdentity: [], keywords: [],
    cardType: {"supertypes": [], "core_types": ["Artifact"], "subtypes": []},
    manaCost: {"type": "Cost", "shards": [], "generic": 1},
    power: null, toughness: null,
    text: "{T}: Add {C}{C}.",
    layers: ["retro-wash", "bloom", "mirror"],
  },
  {
    recipe: "rainbow", name: "Bitterblossom", oracle: "fb868840-09fa-49b1-85cb-b08ad065e972",
    printingId: "776b5cdd-a1e3-4b41-aeb4-d68f1dbaf56d", set: "sld", number: "1898", finishes: ["foil"],
    promoTypes: ["rainbowfoil"], games: ["paper"],
    revision: "1783906684", typeLine: "Kindred Enchantment — Faerie",
    setName: "Secret Lair Drop", releasedAt: "2025-05-12", borderColor: "borderless",
    frameEffects: ["inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/b/9/b9640cbf-b016-410e-9eff-e8924883517b.jpg?1783921908",
    mana: "{1}{B}", cmc: 2.0, colors: ["B"],
    colorIdentity: ["B"], keywords: [],
    cardType: {"supertypes": [], "core_types": ["Kindred", "Enchantment"], "subtypes": ["Faerie"]},
    manaCost: {"type": "Cost", "shards": ["Black"], "generic": 1},
    power: null, toughness: null,
    text: "At the beginning of your upkeep, you lose 1 life and create a 1/1 black Faerie Rogue creature token with flying.",
    layers: ["rainbow-wash", "rainbow-arcs", "rainbow-sheen"],
  },
  {
    recipe: "double_rainbow", name: "Howling Mine", oracle: "d26b27db-a567-4631-b4b6-7294222fbdd1",
    printingId: "f62689d0-5957-41f4-aade-40a0ed4f2468", set: "brr", number: "83z", finishes: ["foil"],
    promoTypes: ["serialized", "doublerainbow"], games: ["paper"],
    revision: "1783919759", typeLine: "Artifact",
    setName: "The Brothers' War Retro Artifacts", releasedAt: "2022-11-18", borderColor: "black",
    frameEffects: [], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/d/7/d7ae7be5-9c44-4707-9450-5074412a4c9f.jpg?1793111944",
    mana: "{2}", cmc: 2.0, colors: [],
    colorIdentity: [], keywords: [],
    cardType: {"supertypes": [], "core_types": ["Artifact"], "subtypes": []},
    manaCost: {"type": "Cost", "shards": [], "generic": 2},
    power: null, toughness: null,
    text: "At the beginning of each player's draw step, if this artifact is untapped, that player draws an additional card.",
    layers: ["wash-soft", "vertical-spectrum", "bloom"],
  },
  {
    recipe: "halo", name: "Questing Beast", oracle: "b685757b-521e-4353-a233-97052359723d",
    printingId: "de1c717a-ede7-4f6d-b9a9-da6cf0fd3d5d", set: "sld", number: "1263", finishes: ["foil"],
    promoTypes: ["halofoil"], games: ["paper"],
    revision: "1783916628", typeLine: "Legendary Creature — Beast",
    setName: "Secret Lair Drop", releasedAt: "2023-04-23", borderColor: "black",
    frameEffects: ["showcase", "legendary"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/e/4/e41cf82d-3213-47ce-a015-6e51a8b07e4f.jpg?1783932604",
    mana: "{2}{G}{G}", cmc: 4.0, colors: ["G"],
    colorIdentity: ["G"], keywords: ["Vigilance", "Haste", "Deathtouch"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Beast"]},
    manaCost: {"type": "Cost", "shards": ["Green", "Green"], "generic": 2},
    power: 4, toughness: 4,
    text: "Vigilance, deathtouch, haste\nQuesting Beast can't be blocked by creatures with power 2 or less.\nCombat damage that would be dealt by creatures you control can't be prevented.\nWhenever Questing Beast deals combat damage to an opponent, it deals that much damage to target planeswalker that player controls.",
    layers: ["pale", "halo-bloom"],
  },
  {
    recipe: "confetti", name: "Nature's Will", oracle: "9837287b-d821-4655-8f01-93fc6c7f0ecc",
    printingId: "e1df9328-97ef-46aa-9d2c-897f62de0427", set: "wot", number: "102", finishes: ["foil"],
    promoTypes: ["confettifoil", "boosterfun"], games: ["paper", "mtgo"],
    revision: "1783914901", typeLine: "Enchantment",
    setName: "Wilds of Eldraine: Enchanting Tales", releasedAt: "2023-09-08", borderColor: "borderless",
    frameEffects: ["inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/7/5/75a291a0-db0d-4ccc-b7ae-240cafa41883.jpg?1783944286",
    mana: "{2}{G}{G}", cmc: 4.0, colors: ["G"],
    colorIdentity: ["G"], keywords: [],
    cardType: {"supertypes": [], "core_types": ["Enchantment"], "subtypes": []},
    manaCost: {"type": "Cost", "shards": ["Green", "Green"], "generic": 2},
    power: null, toughness: null,
    text: "Whenever one or more creatures you control deal combat damage to a player, tap all lands that player controls and untap all lands you control.",
    layers: ["confetti-sweep", "bloom"],
  },
  {
    recipe: "oil_slick", name: "Tyrranax Rex", oracle: "6e42da0c-151e-468d-91cb-5a5b117a9298",
    printingId: "a0c9989f-6314-4bae-9404-430582af2bf5", set: "one", number: "355", finishes: ["foil"],
    promoTypes: ["oilslick", "raisedfoil"], games: ["paper", "mtgo"],
    revision: "1783917939", typeLine: "Creature — Phyrexian Dinosaur",
    setName: "Phyrexia: All Will Be One", releasedAt: "2023-02-10", borderColor: "borderless",
    frameEffects: ["inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/0/f/0fb52b44-da5f-4f7a-a6c2-7924b855e051.jpg?1783918007",
    mana: "{4}{G}{G}{G}", cmc: 7.0, colors: ["G"],
    colorIdentity: ["G"], keywords: ["Toxic", "Haste", "Trample", "Ward"],
    cardType: {"supertypes": [], "core_types": ["Creature"], "subtypes": ["Phyrexian", "Dinosaur"]},
    manaCost: {"type": "Cost", "shards": ["Green", "Green", "Green"], "generic": 4},
    power: 8, toughness: 8,
    text: "This spell can't be countered.\nTrample, ward {4}, haste\nToxic 4 (Players dealt combat damage by this creature also get four poison counters.)",
    layers: ["dark", "oil-sweep"],
  },
  {
    recipe: "chocobo_track", name: "Island", oracle: "b2c6aa39-2d2a-459c-a555-fb48ba993373",
    printingId: "95ef40f4-7d88-4fb6-bfdd-8d07c96e4ff8", set: "fic", number: "479", finishes: ["foil"],
    promoTypes: ["chocobotrackfoil", "universesbeyond", "ffvii"], games: ["paper"],
    revision: "1783904644", typeLine: "Basic Land — Island",
    setName: "Final Fantasy Commander", releasedAt: "2025-12-05", borderColor: "black",
    frameEffects: [], fullArt: true,
    canonicalImage: "https://cards.scryfall.io/normal/front/1/3/1335d293-3dd2-4f13-bd2c-22181f4528ee.jpg?1791578424",
    mana: "", cmc: 0.0, colors: [],
    colorIdentity: ["U"], keywords: [],
    cardType: {"supertypes": ["Basic"], "core_types": ["Land"], "subtypes": ["Island"]},
    manaCost: {"type": "NoCost"},
    power: null, toughness: null,
    text: "({T}: Add {U}.)",
    layers: ["pale", "bloom"],
  },
  {
    recipe: "ripple", name: "Satya, Aetherflux Genius", oracle: "ce8af7dd-49df-4419-9776-4157efc60b0f",
    printingId: "65a9bda0-80eb-4aa9-ad89-9f73e65dbce3", set: "m3c", number: "142", finishes: ["foil"],
    promoTypes: ["ripplefoil", "portrait", "boosterfun"], games: ["paper", "mtgo"],
    revision: "1783911398", typeLine: "Legendary Creature — Human Artificer",
    setName: "Modern Horizons 3 Commander", releasedAt: "2024-06-14", borderColor: "borderless",
    frameEffects: ["legendary", "inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/3/b/3b964bbe-54cc-425c-9cc6-c877f82af7ba.jpg?1783911437",
    mana: "{1}{U}{R}{W}", cmc: 4.0, colors: ["R", "U", "W"],
    colorIdentity: ["R", "U", "W"], keywords: ["Haste", "Menace"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Human", "Artificer"]},
    manaCost: {"type": "Cost", "shards": ["Blue", "Red", "White"], "generic": 1},
    power: 3, toughness: 5,
    text: "Menace, haste\nWhenever Satya attacks, create a tapped and attacking token that's a copy of up to one other target nontoken creature you control. You get {E}{E} (two energy counters). At the beginning of the next end step, sacrifice that token unless you pay an amount of {E} equal to its mana value.",
    layers: ["ripple-a", "ripple-b", "ripple-spectrum"],
  },
  {
    recipe: "step_and_compleat", name: "Sheoldred, the Apocalypse", oracle: "34f34409-326d-4994-a0ea-1a69aa278f03",
    printingId: "5ee7c1b3-36c3-4f81-a45d-f34331db5b18", set: "dmu", number: "436", finishes: ["foil"],
    promoTypes: ["boosterfun", "setextension", "stepandcompleat", "concept"], games: ["paper"],
    revision: "1783918186", typeLine: "Legendary Creature — Phyrexian Praetor",
    setName: "Dominaria United", releasedAt: "2023-02-03", borderColor: "borderless",
    frameEffects: ["legendary", "inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/d/6/d67be074-cdd4-41d9-ac89-0a0456c4e4b2.jpg?1783921327",
    mana: "{2}{B}{B}", cmc: 4.0, colors: ["B"],
    colorIdentity: ["B"], keywords: ["Deathtouch"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Phyrexian", "Praetor"]},
    manaCost: {"type": "Cost", "shards": ["Black", "Black"], "generic": 2},
    power: 4, toughness: 5,
    text: "Deathtouch\nWhenever you draw a card, you gain 2 life.\nWhenever an opponent draws a card, they lose 2 life.",
    layers: ["phyrexian-base", "phyrexian-lit", "step-wash", "step-bloom"],
  },
  {
    recipe: "mana", name: "Koma, World-Eater", oracle: "1ebf2142-f171-40cd-8143-15f50084b707",
    printingId: "a338cc7f-1134-42b4-b384-a93a4f92edc9", set: "fdn", number: "408", finishes: ["foil"],
    promoTypes: ["manafoil", "boosterfun"], games: ["paper", "mtgo"],
    revision: "1783908998", typeLine: "Legendary Creature — Serpent",
    setName: "Foundations", releasedAt: "2024-11-15", borderColor: "borderless",
    frameEffects: ["legendary", "inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/c/3/c3b92caa-3401-4b11-9515-152f3e057c05.jpg?1783909091",
    mana: "{3}{G}{G}{U}{U}", cmc: 7.0, colors: ["G", "U"],
    colorIdentity: ["G", "U"], keywords: ["Trample", "Ward"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Serpent"]},
    manaCost: {"type": "Cost", "shards": ["Green", "Green", "Blue", "Blue"], "generic": 3},
    power: 8, toughness: 12,
    text: "This spell can't be countered.\nTrample, ward {4}\nWhenever Koma deals combat damage to a player, create four 3/3 blue Serpent creature tokens named Koma's Coil.",
    layers: ["mana-dots-base", "mana-dots-lit", "mana-sweep", "vertical-spectrum"],
  },
  {
    recipe: "textured", name: "Liliana, the Last Hope", oracle: "64a9a6b4-26b5-4d23-be86-85c54e9c4727",
    printingId: "d5e2a410-fca6-4d3d-9b6b-519a968e5e86", set: "2x2", number: "573", finishes: ["foil"],
    promoTypes: ["textured", "boosterfun"], games: ["paper"],
    revision: "1783921685", typeLine: "Legendary Planeswalker — Liliana",
    setName: "Double Masters 2022", releasedAt: "2022-07-08", borderColor: "borderless",
    frameEffects: ["inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/f/7/f7ae5085-0d0d-4d7d-80a3-614315a07de5.jpg?1783921903",
    mana: "{1}{B}{B}", cmc: 3.0, colors: ["B"],
    colorIdentity: ["B"], keywords: ["Mill"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Planeswalker"], "subtypes": ["Liliana"]},
    manaCost: {"type": "Cost", "shards": ["Black", "Black"], "generic": 1},
    power: null, toughness: null, loyalty: 3,
    text: "[+1]: Up to one target creature gets -2/-1 until your next turn.\n[−2]: Mill two cards, then you may return a creature card from your graveyard to your hand.\n[−7]: You get an emblem with \"At the beginning of your end step, create X 2/2 black Zombie creature tokens, where X is two plus the number of Zombies you control.\"",
    layers: ["guilloche-base", "guilloche-lit", "textured-wash", "pale"],
  },
  {
    recipe: "masterpiece", name: "Mox Opal", oracle: "de2440de-e948-4811-903c-0bbe376ff64d",
    printingId: "522b853d-cfd9-466b-a6ff-08b466be2b6f", set: "mps", number: "19", finishes: ["foil"],
    promoTypes: [], games: ["paper", "mtgo"],
    revision: "1783937249", typeLine: "Legendary Artifact",
    setName: "Kaladesh Inventions", releasedAt: "2016-09-30", borderColor: "black",
    frameEffects: [], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/5/6/56001a36-126b-4c08-af98-a6cc4d84210e.jpg?1783930101",
    mana: "{0}", cmc: 0.0, colors: [],
    colorIdentity: [], keywords: ["Metalcraft"],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Artifact"], "subtypes": []},
    manaCost: {"type": "Cost", "shards": [], "generic": 0},
    power: null, toughness: null,
    text: "Metalcraft — {T}: Add one mana of any color. Activate only if you control three or more artifacts.",
    layers: ["masterpiece-base", "masterpiece-spectrum", "masterpiece-sweep", "bloom"],
  },
  {
    recipe: "first_place", name: "Aatchik, Emerald Radian", oracle: "405c4a7b-dbb3-48a1-9205-7dbe6e2ad363",
    printingId: "71074080-d83d-4b4a-b385-f918186530b4", set: "dft", number: "473", finishes: ["foil"],
    promoTypes: ["firstplacefoil", "boxtopper"], games: ["paper", "mtgo"],
    revision: "1783907776", typeLine: "Legendary Creature — Insect Druid",
    setName: "Aetherdrift", releasedAt: "2025-02-14", borderColor: "yellow",
    frameEffects: ["legendary", "inverted"], fullArt: false,
    canonicalImage: "https://cards.scryfall.io/normal/front/f/b/fbdaa29b-85ff-4a06-b27e-fcdbdfd4a3fe.jpg?1783907862",
    mana: "{3}{B}{B}{G}", cmc: 6.0, colors: ["B", "G"],
    colorIdentity: ["B", "G"], keywords: [],
    cardType: {"supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Insect", "Druid"]},
    manaCost: {"type": "Cost", "shards": ["Black", "Black", "Green"], "generic": 3},
    power: 3, toughness: 3,
    text: "When Aatchik enters, create a 1/1 green Insect creature token for each artifact and/or creature card in your graveyard.\nWhenever another Insect you control dies, put a +1/+1 counter on Aatchik. Each opponent loses 1 life.",
    layers: ["first-place-spectrum", "first-place-edge", "first-place-sweep", "bloom"],
  },
] as const;

const phaseChecks = {
  retro: [".foil-mirror", "mask"],
  rainbow: [".foil-rainbow-arcs", "opacity"],
  double_rainbow: [".foil-vertical-spectrum", "mask"],
  halo: [".foil-pale", "mask"],
  confetti: [".foil-confetti-sweep", "mask"],
  oil_slick: [".foil-oil-sweep", "mask"],
  chocobo_track: [".foil-pale", "mask"],
  ripple: [".foil-ripple-a", "mask"],
  step_and_compleat: [".foil-phyrexian-lit", "mask"],
  mana: [".foil-vertical-spectrum", "mask"],
  textured: [".foil-guilloche-lit", "mask"],
  masterpiece: [".foil-masterpiece-sweep", "position"],
  first_place: [".foil-first-place-sweep", "mask"],
} as const satisfies Partial<Record<typeof cards[number]["recipe"], readonly [string, string]>>;

function phaseCheck(recipe: typeof cards[number]["recipe"]) {
  return Object.hasOwn(phaseChecks, recipe) ? phaseChecks[recipe as keyof typeof phaseChecks] : undefined;
}

const unmaskedLayers = new Set([
  ".foil-galaxy-tint", ".foil-retro-wash", ".foil-rainbow-wash",
  ".foil-rainbow-arcs", ".foil-wash-soft", ".foil-dark",
  ".foil-phyrexian-base", ".foil-mana-dots-base", ".foil-guilloche-base",
  ".foil-masterpiece-base", ".foil-masterpiece-spectrum", ".foil-first-place-spectrum",
]);

const patternedBackgrounds: Record<string, string> = {
  ".foil-ripple-a": "radial-gradient(",
  ".foil-ripple-b": "radial-gradient(",
  ".foil-mana-dots-base": "radial-gradient(",
  ".foil-mana-dots-lit": "radial-gradient(",
  ".foil-guilloche-base": "repeating-radial-gradient(",
  ".foil-guilloche-lit": "repeating-radial-gradient(",
  ".foil-masterpiece-sweep": "rgb(245, 215, 122)",
  ".foil-first-place-edge": "rgb(245, 215, 122)",
};

function imageUrl(card: typeof cards[number]) {
  const [first, second] = card.printingId;
  return `https://cards.scryfall.io/normal/front/${first}/${second}/${card.printingId}.jpg?${card.revision}`;
}

async function loadBoard(page: Page) {
  const database = Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), {
    name: card.name, scryfall_oracle_id: card.oracle, card_type: card.cardType, mana_cost: card.manaCost,
    power: card.power === null ? null : { type: "Fixed", value: card.power },
    toughness: card.toughness === null ? null : { type: "Fixed", value: card.toughness },
    loyalty: "loyalty" in card ? String(card.loyalty) : null, defense: null, oracle_text: card.text,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  }]));
  const printingRows = cards.map((card) => ({
    id: card.printingId, set: card.set, collector_number: card.number, finishes: card.finishes,
    set_name: card.setName, released_at: card.releasedAt, border_color: card.borderColor,
    frame_effects: card.frameEffects, full_art: card.fullArt,
    games: card.games, promo_types: card.promoTypes, faces: [{ normal: imageUrl(card) }],
  }));
  const catalog = Object.fromEntries(cards.map(({ oracle }) => [
    oracle, printingRows.filter((_, index) => cards[index].oracle === oracle),
  ]));
  const names = Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), {
    oracle_id: card.oracle, name: card.name, layout: "normal", type_line: card.typeLine,
    mana_cost: card.mana, cmc: card.cmc, colors: card.colors, color_identity: card.colorIdentity, keywords: card.keywords,
    face_names: [card.name.toLowerCase()], faces: [{ normal: card.canonicalImage, orientation: "portrait" }],
  }]));
  await page.route((url) => url.pathname === "/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route((url) => url.pathname === "/scryfall-data.json", (route) => route.fulfill({ json: names }));
  await page.route((url) => /^\/scryfall-printings(?:-shard-[0-9a-f]+)?\.json$/.test(url.pathname), (route) => {
    const fileName = new URL(route.request().url()).pathname.split("/").pop() ?? "";
    return route.fulfill({ json: printingsFixtureBody(catalog, fileName, width) ?? {} });
  });
  await page.route((url) => url.pathname === "/scryfall-printings-singletons.json", (route) => route.fulfill({ json: {} }));
  await page.route((url) => url.pathname === "/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://cards.scryfall.io/**", (route) => {
    const url = new URL(route.request().url());
    const card = cards.find((row) => url.pathname.endsWith(`/${row.printingId}.jpg`)
      && url.search === `?${row.revision}`);
    if (!card) return route.abort();
    // Deterministic decoded image bytes for computed-style checks.
    return route.fulfill({
      contentType: "image/svg+xml",
      body: '<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="#303749"/></svg>',
    });
  });

  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
      language: "en", battlefieldCardDisplay: "full_card", cardPreviewMode: "side",
      animationSpeedMultiplier: 0, showOwnerPrintings: true, nativeEngineEnabled: false, priorityPassingMode: "FullControl",
    } }));
  });
  const objects = cards.map((card, index) => {
    const id = index + 10;
    // Place the patterned recipes across the table, including the second Mox Opal.
    const player = index >= cards.findIndex(({ recipe }) => recipe === "ripple") ? 1 : 0;
    const loyalty = "loyalty" in card ? card.loyalty : null;
    const printedRef = { oracle_id: card.oracle, face_name: card.name };
    // WASM derives resolved_finish from the retained annotation on import.
    const printing = {
      set_code: card.set, collector_number: card.number,
      finish: card.recipe === "etched" ? "etched" : { foil: card.recipe },
      resolved_finish: "nonfoil",
    };
    return {
      id, card_id: id, owner: player, controller: player, name: card.name, zone: "Battlefield",
      tapped: false, face_down: false, flipped: false, transformed: false, damage_marked: 0,
      dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: loyalty === null ? {} : { loyalty }, is_commander: false,
      power: card.power, toughness: card.toughness, base_power: card.power, base_toughness: card.toughness,
      loyalty, card_types: card.cardType, mana_cost: card.manaCost, keywords: [], base_keywords: [],
      abilities: [], trigger_definitions: [], replacement_definitions: [], static_definitions: [],
      color: [], base_color: [], timestamp: id, entered_battlefield_turn: 1,
      printed_ref: printedRef, base_printed_ref: printedRef, printing, base_printing: printing,
    };
  });
  const state = {
    ...contract.data.state,
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.map(({ id }) => id), next_object_id: cards.length + 10, next_timestamp: cards.length + 10,
    waiting_for: { type: "Priority", data: { player: 0 } }, priority_player: 0,
    priority_passing_modes: { 0: "FullControl" },
  };

  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

function boardImage(page: Page, index: number) {
  return page.locator(`[data-object-id="${index + 10}"]`).getByRole("img", { name: cards[index].name, exact: true });
}

async function expectExactImage(image: Locator, card: typeof cards[number]) {
  await expect(image).toBeVisible();
  await expect.poll(() => image.evaluate((node: HTMLImageElement) =>
    node.complete && node.naturalWidth > 0 ? node.currentSrc.replace("/small/", "/normal/") : "",
  )).toBe(imageUrl(card));
}

function foilOverlay(image: Locator) {
  return image.locator("xpath=following-sibling::*[1][@data-card-foil]");
}

async function openFoilSettings(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  return {
    checkbox: settings.getByRole("checkbox", { name: "Show foil effects", exact: true }),
    close: settings.getByRole("button", { name: "Close Settings", exact: true }),
  };
}

async function sample(overlay: Locator, selectors: readonly string[]) {
  return overlay.evaluate(async (node, selectors) => {
    const read = () => ({
      phase: getComputedStyle(node).getPropertyValue("--foil-phase").trim(),
      layers: selectors.map((selector) => {
        const layer = selector ? node.querySelector(selector) : node;
        if (!layer) throw new Error(`Missing foil layer ${selector}`);
        const css = getComputedStyle(layer);
        const { width, height } = layer.getBoundingClientRect();
        return {
          display: css.display, visibility: css.visibility, opacity: Number(css.opacity),
          mask: css.maskImage, background: css.backgroundImage, color: css.backgroundColor,
          position: css.backgroundPosition, width, height,
        };
      }),
    });
    const first = read();
    for (let frame = 0; frame < 4; frame++) {
      await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    }
    return { first, later: read() };
  }, selectors);
}

async function sampleKnownPhases(overlay: Locator, [selector, property]: NonNullable<ReturnType<typeof phaseCheck>>) {
  return overlay.evaluate((node, { selector, property }) => {
    const layer = node.querySelector(selector);
    if (!layer) throw new Error(`Missing foil layer ${selector}`);
    const style = getComputedStyle(node);
    const period = Number(style.getPropertyValue("--foil-period")) * Number(style.getPropertyValue("--foil-period-scale"));
    const offset = Number(style.getPropertyValue("--foil-offset"));
    const element = node as HTMLElement;
    const time = "--card-foil-time";
    try {
      return [.25, .375].map((phase) => {
        // Override the clock input on this overlay only. Leave CSS to compute its phase.
        element.style.setProperty(time, String((1 + phase - offset) * period));
        const css = getComputedStyle(layer);
        const value = { mask: css.maskImage, opacity: css.opacity, position: css.backgroundPosition }[property];
        return { phase: style.getPropertyValue("--foil-phase").trim(), value };
      });
    } finally {
      element.style.removeProperty(time);
    }
  }, { selector, property });
}

test("exact foil recipes paint at a fixed phase under reduced motion and advance in moving mode", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await loadBoard(page);
  const overlays = await Promise.all(cards.map(async (card, index) => {
    const image = boardImage(page, index);
    await expectExactImage(image, card);
    const overlay = foilOverlay(image);
    await expect(overlay).toHaveAttribute("data-card-foil", card.recipe);
    return overlay;
  }));
  for (const [index, card] of cards.entries()) {
    const overlay = overlays[index];
    await expect(overlay).toHaveAttribute("data-foil-motion", "static");
    const selectors = card.layers.length
      ? card.layers.map((layer) => `.${card.recipe === "surge" ? "" : "foil-"}${layer}`)
      : [""];
    const check = phaseCheck(card.recipe);
    if (check) {
      expect(await overlay.locator(":scope > span").evaluateAll((layers) =>
        layers.map((layer) => layer.classList.item(0)))).toEqual(selectors.map((selector) => selector.slice(1)));
      const [first, second] = await sampleKnownPhases(overlay, check);
      expect(first.phase, card.recipe).toBe(".45");
      expect(second, card.recipe).toEqual(first);
    }
    const { first, later } = await sample(overlay, selectors);
    expect(first.phase, card.recipe).toBe(".45");
    expect(later, card.recipe).toEqual(first);
    if (card.recipe === "etched") {
      await expect(overlay.locator(".foil-etched-glitter")).toHaveCSS("opacity", "0.525");
    }
    if (card.recipe === "standard") {
      expect(await overlay.evaluate((node) => getComputedStyle(node, "::before").display)).toBe("none");
    } else if (card.recipe === "surge") {
      await expect(overlay.locator(".surge-sweep")).toHaveCSS("display", "none");
    } else if (card.recipe === "step_and_compleat") {
      await expect(overlay.locator(".foil-step-wash")).toHaveCSS("opacity", "0.189");
      await expect(overlay).toHaveAttribute("aria-hidden", "true");
      for (const variant of ["base", "lit"]) {
        const glyphs = overlay.locator(`.foil-phyrexian-${variant}`);
        await expect(glyphs).toContainText("Φ");
        await expect(glyphs).toHaveCSS("background-clip", "text");
      }
    } else if (card.recipe === "first_place") {
      for (const variant of ["edge", "sweep"]) {
        await expect(overlay.locator(`.foil-first-place-${variant}`))
          .toHaveCSS("mask-composite", "intersect, add, add, add, add");
      }
    }
    for (const [layerIndex, layer] of first.layers.entries()) {
      const label = selectors[layerIndex] || card.recipe;
      expect(layer.display, label).toBe("block");
      expect(layer.visibility, label).toBe("visible");
      expect(layer.opacity, label).toBeGreaterThan(0);
      expect(layer.background !== "none" || layer.color !== "rgba(0, 0, 0, 0)", label).toBe(true);
      const pattern = patternedBackgrounds[label];
      if (pattern) expect(layer.background, label).toContain(pattern);
      expect(layer.width, label).toBeGreaterThan(0);
      expect(layer.height, label).toBeGreaterThan(0);
      if (card.recipe === "standard") {
        expect(layer.background, label).toContain("linear-gradient");
      } else if (unmaskedLayers.has(label)) {
        expect(layer.mask, label).toBe("none");
        if (label === ".foil-dark") {
          expect(layer.color, label).toBe("rgba(0, 0, 0, 0.42)");
        } else {
          expect(layer.background, label).toContain("gradient");
        }
      } else {
        expect(layer.mask, label).not.toBe("none");
      }
    }
  }

  await page.emulateMedia({ reducedMotion: "no-preference" });
  for (const [index, card] of cards.entries()) {
    const check = phaseCheck(card.recipe);
    if (!check) continue;
    const overlay = overlays[index];
    await expect(overlay).toHaveAttribute("data-foil-motion", "moving");
    const [first, second] = await sampleKnownPhases(overlay, check);
    expect(second.value, card.recipe).not.toBe(first.value);
  }

  const moving = [
    [0, ".foil-fracture-facets", "mask"],
    [1, ".foil-galaxy-stars-a", "opacity"],
    [1, ".foil-galaxy-stars-b", "opacity"],
    [1, ".foil-galaxy-flare", "mask"],
    [2, ".foil-etched-glitter", "mask"],
    [4, ".surge-strokes", "position"],
  ] as const;
  for (const [index, selector, property] of moving) {
    const overlay = overlays[index];
    await expect(overlay).toHaveAttribute("data-foil-motion", "moving");
    const { first, later } = await sample(overlay, [selector]);
    expect(later.layers[0][property], selector).not.toBe(first.layers[0][property]);
  }
});

test("Etched phase follows the shared clock with a 12-second base period", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await loadBoard(page);
  const image = boardImage(page, 2);
  await expectExactImage(image, cards[2]);
  const overlay = foilOverlay(image);
  await expect(overlay).toHaveAttribute("data-card-foil", "etched");
  await expect(overlay).toHaveAttribute("data-foil-motion", "moving");
  const samples = await overlay.evaluate((node) => {
    const element = node as HTMLElement;
    const style = getComputedStyle(element);
    const scale = Number(style.getPropertyValue("--foil-period-scale"));
    const offset = Number(style.getPropertyValue("--foil-offset"));
    // Read the CSS phase as a resolved percentage through the sweep position.
    element.style.backgroundPositionX = "var(--foil-position)";
    try {
      return [0, 3000, 12000].map((time) => {
        element.style.setProperty("--card-foil-time", String(time));
        return {
          actual: parseFloat(style.backgroundPositionX) / 100,
          expected: (time / (12000 * scale) + offset) % 1,
        };
      });
    } finally {
      element.style.removeProperty("--card-foil-time");
      element.style.removeProperty("background-position-x");
    }
  });
  for (const { actual, expected } of samples) {
    expect(actual).toBeCloseTo(expected, 5);
  }
});

test("foil layers align with a centered preview image at a nonzero offset", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await loadBoard(page);
  // Center the exact image within its preview frame to exercise the same offset
  // as the compact preview, independently of the viewport and preview size.
  await page.addStyleTag({ content: `
    [data-card-preview] img[draggable="false"] {
      position: absolute; left: 10%; top: 10%; width: 80%; height: 80%;
    }
  ` });
  for (const recipe of ["fracture", "surge"] as const) {
    const index = cards.findIndex((card) => card.recipe === recipe);
    const card = cards[index];
    // Hover only once the exact art has painted. Until then the board shows
    // text fallbacks, and the art loading in reflows the cards out from under
    // a pointer that is already resting there, so the preview never opens.
    const boardCard = boardImage(page, index);
    await expectExactImage(boardCard, card);
    await boardCard.hover();
    const image = page.locator("[data-card-preview]").getByRole("img", { name: card.name, exact: true });
    await expectExactImage(image, card);
    const overlay = foilOverlay(image);
    await expect(overlay).toHaveAttribute("data-foil-motion", "moving");
    await expect.poll(() => overlay.evaluate((node) => {
      const image = node.previousElementSibling as HTMLImageElement;
      return Math.min(image.offsetTop, image.offsetLeft);
    })).toBeGreaterThan(0);
    const geometry = await overlay.evaluate((node) => {
      const rect = (element: Element) => {
        const { x, y, width, height } = element.getBoundingClientRect();
        return [x, y, width, height];
      };
      return {
        image: rect(node.previousElementSibling!),
        layers: Array.from(node.children, (layer) => ({ name: layer.className, rect: rect(layer) })),
      };
    });
    expect(geometry.layers).toHaveLength(recipe === "surge" ? 6 : card.layers.length);
    for (const layer of geometry.layers) {
      for (const [axis, value] of layer.rect.entries()) {
        expect.soft(Math.abs(value - geometry.image[axis]), layer.name).toBeLessThan(1);
      }
    }
  }
});

async function samplePixels(image: Locator, points: readonly (readonly [number, number])[]) {
  const png = await image.screenshot({ scale: "css" });
  return image.evaluate(async (_, { data, points }) => {
    const bitmap = new Image();
    bitmap.src = `data:image/png;base64,${data}`;
    await bitmap.decode();
    const canvas = document.createElement("canvas");
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const ctx = canvas.getContext("2d")!;
    ctx.drawImage(bitmap, 0, 0);
    return points.map(([x, y]) => {
      const [r, g, b] = ctx.getImageData(Math.floor(x * bitmap.width), Math.floor(y * bitmap.height), 1, 1).data;
      return r + g + b;
    });
  }, { data: png.toString("base64"), points });
}

test("Fracture and Etched blooms respect their region while the band passes through it", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await loadBoard(page);
  const controls = await page.addStyleTag({ content: `
    [data-card-foil="fracture"], [data-card-foil="etched"] { --foil-phase: .5 !important; }
    [data-card-foil="fracture"] > :not(.foil-fracture-bloom),
    [data-card-foil="etched"] > :not(.foil-etched-bloom) { visibility: hidden; }
  ` });
  for (const { recipe, points, limits } of [
    // At phase .5 the 115deg band crosses the bottom strip left of center. The strip sample stays a few pixels inside the card:
    // its frame has a fixed width, so on a small card a point at .96 is on the frame, where the bloom is not drawn.
    { recipe: "fracture", points: [[.5, .65], [.2, .95]], limits: [[.8, 1.2], [0, .05]] },
    // The etched texture allows full light on the frame and attenuates the art
    // and text box to 10% and 30% respectively.
    { recipe: "etched", points: [[.05, .75], [.5, .4], [.5, .75]], limits: [[.8, 1.2], [0, .25], [.12, .5]] },
  ] as const) {
    const index = cards.findIndex((card) => card.recipe === recipe);
    const image = boardImage(page, index);
    await expectExactImage(image, cards[index]);
    // The sample points sit near edges of the etched texture: put the card on whole pixels, so they read the same texels wherever the
    // row's layout places it.
    await image.evaluate((node) => {
      const frame = node.parentElement!;
      const { x, y } = frame.getBoundingClientRect();
      frame.style.translate = `${Math.round(x) - x}px ${Math.round(y) - y}px`;
    });
    const bloom = foilOverlay(image).locator(`.foil-${recipe}-bloom`);
    await expect(bloom).toBeVisible();
    const masked = await samplePixels(image, points);
    const selector = `[data-card-foil="${recipe}"] > .foil-${recipe}-bloom`;
    const unmask = await page.addStyleTag({ content: `${selector} { mask-image: var(--foil-band-mask); }` });
    const bandOnly = await samplePixels(image, points);
    await unmask.evaluate((node) => (node as Element).remove());
    const hide = await page.addStyleTag({ content: `${selector} { visibility: hidden; }` });
    const baseline = await samplePixels(image, points);
    await hide.evaluate((node) => (node as Element).remove());
    for (const [index, [min, max]] of limits.entries()) {
      const label = `${recipe} at ${points[index].join(", ")}`;
      const bandLight = bandOnly[index] - baseline[index];
      expect(bandLight, label).toBeGreaterThan(3);
      const fraction = (masked[index] - baseline[index]) / bandLight;
      expect.soft(fraction, label).toBeGreaterThanOrEqual(min);
      expect.soft(fraction, label).toBeLessThanOrEqual(max);
    }
  }
  await controls.evaluate((node) => (node as Element).remove());
});

test("ported foil layers use the approved blend and opacity at a fixed sweep phase", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await loadBoard(page);
  await page.addStyleTag({ content: `[data-foil-motion="moving"] { --foil-phase: .375 !important; }` });
  for (const [recipe, layers] of [
    ["rainbow", [["rainbow-arcs", "color-dodge", "0.45"]]],
    ["step_and_compleat", [
      ["phyrexian-base", "normal", "0.12"], ["phyrexian-lit", "normal", "1"], ["step-wash", "color-dodge", "0.42"],
    ]],
    ["first_place", [["first-place-edge", "normal", "1"]]],
    ["textured", [["textured-wash", "color-dodge", "0.42"]]],
  ] as const) {
    const index = cards.findIndex((card) => card.recipe === recipe);
    const image = boardImage(page, index);
    await expectExactImage(image, cards[index]);
    const overlay = foilOverlay(image);
    await expect(overlay).toHaveAttribute("data-foil-motion", "moving");
    for (const [name, blend, opacity] of layers) {
      const layer = overlay.locator(`.foil-${name}`);
      await expect(layer).toBeVisible();
      expect.soft(await layer.evaluate((node) => {
        const css = getComputedStyle(node);
        return [css.mixBlendMode, css.opacity];
      }), name).toEqual([blend, opacity]);
    }
  }
});

test("Visual foil opt-out survives reload and toggles both sides without replacing the exact images", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await loadBoard(page);
  const visible = [0, cards.findIndex(({ recipe }) => recipe === "ripple")].map((index) => {
    const image = boardImage(page, index);
    return { card: cards[index], image, overlay: foilOverlay(image) };
  });
  const expectPaint = async () => {
    for (const { card, image, overlay } of visible) {
      await expectExactImage(image, card);
      await expect(overlay).toHaveAttribute("data-card-foil", card.recipe);
      await expect(overlay).toHaveAttribute("data-foil-motion", "static");
      const layer = overlay.locator(`.foil-${card.layers[0]}`);
      await expect(layer).toBeVisible();
      expect(await layer.evaluate((node) => Number(getComputedStyle(node).opacity))).toBeGreaterThan(0);
    }
  };
  const expectPlain = async () => {
    for (const { card, image, overlay } of visible) {
      await expectExactImage(image, card);
      await expect(overlay).toHaveCount(0);
    }
  };

  await expectPaint();
  const originalImages = await Promise.all(visible.map(({ image }) => image.elementHandle()));
  const expectSameImages = async (originals: typeof originalImages) => {
    for (const [index, { image }] of visible.entries()) {
      expect(await image.evaluate((node, original) => node === original, originals[index])).toBe(true);
    }
  };
  const initial = await openFoilSettings(page);
  await expect(initial.checkbox).toBeChecked();
  await initial.checkbox.uncheck();
  await initial.close.click();
  await expectPlain();
  await expectSameImages(originalImages);

  const enable = await openFoilSettings(page);
  await enable.checkbox.check();
  await enable.close.click();
  await expectPaint();
  await expectSameImages(originalImages);

  const disable = await openFoilSettings(page);
  await disable.checkbox.uncheck();
  await disable.close.click();
  await expectPlain();

  await page.reload();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await expectPlain();

  const reloadedImages = await Promise.all(visible.map(({ image }) => image.elementHandle()));
  const persisted = await openFoilSettings(page);
  await expect(persisted.checkbox).not.toBeChecked();
  await persisted.checkbox.check();
  await persisted.close.click();
  await expectPaint();
  await expectSameImages(reloadedImages);
});
