import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject } from "../../adapter/types.ts";
import type { PrintingEntry } from "../../services/scryfall.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { growsIntoTile, growVerdict, sameCardPicture, warmGrowPrintings } from "../growEligibility.ts";

const scryfallMock = vi.hoisted(() => ({
  resident: new Map<string, PrintingEntry[]>(),
  getCardPrintings: vi.fn(async (_oracleId: string) => [] as PrintingEntry[]),
}));

vi.mock("../../services/scryfall.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/scryfall.ts")>();
  return {
    ...actual,
    residentOraclePrintings: (oracleId: string) => scryfallMock.resident.get(oracleId),
    getCardPrintings: scryfallMock.getCardPrintings,
  };
});

const X = 7;
const LLANOWAR_ORACLE = "eef9b8a1-9b3e-4f8e-a0e6-5d1b6c4e8f21";
const ATRAXA_ORACLE = "2f1c5d7e-6a4b-4c8d-9e0f-1a2b3c4d5e6f";
const WITNESS_ORACLE = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";

function printing(id: string, overrides: Partial<PrintingEntry> = {}): PrintingEntry {
  return {
    id,
    set: "m19",
    set_name: "Core Set 2019",
    collector_number: "314",
    released_at: "2018-07-13",
    border_color: "black",
    frame: "2015",
    frame_effects: [],
    full_art: false,
    faces: [{
      normal: `https://cards.scryfall.io/normal/front/8/f/${id}.jpg?1783905591`,
      art_crop: `https://cards.scryfall.io/art_crop/front/8/f/${id}.jpg?1783905591`,
    }],
    ...overrides,
  };
}

const MODERN_ELVES = printing("8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b");
const LEGENDARY_ATRAXA = printing("b0d6d9e2-58b7-4d0d-8f22-2a3b4c5d6e7f", {
  set: "c16",
  set_name: "Commander 2016",
  collector_number: "28",
  frame_effects: ["legendary"],
});
const MODERN_WITNESS = printing("05c1ce9a-2d66-4815-aead-91257fe1ff74", {
  set: "aa2",
  set_name: "Arena Anthology 2",
  collector_number: "13",
  released_at: "2025-08-19",
});
const FULL_ART_WITNESS = printing("9e29f615-e2db-428b-9459-50190ee614ea", {
  set: "sld",
  set_name: "Secret Lair Drop",
  collector_number: "1522★",
  released_at: "2024-02-05",
  border_color: "borderless",
  full_art: true,
});

function faceUrl(entry: PrintingEntry): string | null {
  return entry.faces[0]?.normal ?? null;
}

function card(overrides: Partial<GameObject> = {}): GameObject {
  return buildGameObject({
    id: X,
    name: "Llanowar Elves",
    power: 1,
    base_power: 1,
    toughness: 1,
    base_toughness: 1,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Druid"] },
    color: ["Green"],
    base_color: ["Green"],
    printed_ref: { oracle_id: LLANOWAR_ORACLE, face_name: "Llanowar Elves" },
    ...overrides,
  });
}

function place(
  object: GameObject,
  shown: string | null = faceUrl(MODERN_ELVES),
  printings: readonly PrintingEntry[] | null = [MODERN_ELVES],
): boolean {
  useGameStore.setState({
    gameState: buildGameState({
      objects: buildObjectMap(object),
      battlefield: [object.id],
    }),
  });
  scryfallMock.resident.clear();
  const oracleId = object.printed_ref?.oracle_id.toLowerCase();
  if (oracleId && printings) scryfallMock.resident.set(oracleId, [...printings]);
  return growsIntoTile(object.id, shown);
}

function setReducedMotion(matches: boolean): void {
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) => ({
      matches,
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }),
  });
}

beforeEach(() => {
  usePreferencesStore.setState({
    battlefieldCardDisplay: "art_crop",
    showOwnerPrintings: true,
    artChain: [],
    artOverrides: {},
  });
  setReducedMotion(false);
  scryfallMock.getCardPrintings.mockClear();
});

afterEach(() => {
  useGameStore.getState().reset();
  setReducedMotion(false);
});

describe("growsIntoTile", () => {
  it("allows a plain modern-frame Llanowar Elves shown for any seat with the default art settings", () => {
    expect(place(card({ owner: 1, controller: 1 }))).toBe(true);
  });

  it("allows Atraxa, Praetors' Voice 4/4 with the legendary frame effect", () => {
    const atraxa = card({
      name: "Atraxa, Praetors' Voice",
      power: 4,
      base_power: 4,
      toughness: 4,
      base_toughness: 4,
      card_types: {
        supertypes: ["Legendary"],
        core_types: ["Creature"],
        subtypes: ["Phyrexian", "Angel", "Horror"],
      },
      printed_ref: { oracle_id: ATRAXA_ORACLE, face_name: "Atraxa, Praetors' Voice" },
    });
    expect(place(atraxa, faceUrl(LEGENDARY_ATRAXA), [LEGENDARY_ATRAXA])).toBe(true);
  });

  it("allows a token copy that shows a card picture", () => {
    expect(place(card({ is_token: true, display_source: "Card" }))).toBe(true);
  });

  it("ignores the query string when matching the picture", () => {
    expect(place(card(), `${faceUrl(MODERN_ELVES)}?cache=bust`)).toBe(true);
  });

  it("rejects an absent object", () => {
    useGameStore.setState({ gameState: buildGameState({ objects: {} }) });
    expect(growsIntoTile(X, faceUrl(MODERN_ELVES))).toBe(false);
  });

  it("rejects a face-down Llanowar Elves", () => {
    expect(place(card({ face_down: true }))).toBe(false);
  });

  it("rejects a Soldier token shown with its token picture", () => {
    const soldier = card({
      name: "Soldier",
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Soldier"] },
      is_token: true,
      display_source: "Token",
      printed_ref: null,
    });
    expect(place(soldier, "https://cards.scryfall.io/normal/front/1/1/soldier.jpg", null)).toBe(false);
  });

  it("rejects when the printings list is not resident", () => {
    expect(place(card(), faceUrl(MODERN_ELVES), null)).toBe(false);
  });

  it("rejects when the printed identity is unknown", () => {
    const object = card({ name: "Unlisted Card", printed_ref: null });
    expect(place(object, faceUrl(MODERN_ELVES), null)).toBe(false);
  });

  it("rejects a foreign-language or custom URL", () => {
    expect(place(card(), "https://cards.scryfall.io/normal/front/9/e/foreign-witness.jpg?1")).toBe(false);
    expect(place(card(), "blob:https://cards.scryfall.io/normal/front/8/f/8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b.jpg")).toBe(false);
    expect(place(card(), "https://packs.example/cards/8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b.jpg")).toBe(false);
  });

  it("follows the shown printing for an art override", () => {
    const witness = card({
      name: "Eternal Witness",
      power: 2,
      base_power: 2,
      toughness: 1,
      base_toughness: 1,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Shaman"] },
      printed_ref: { oracle_id: WITNESS_ORACLE, face_name: "Eternal Witness" },
    });
    const rows = [MODERN_WITNESS, FULL_ART_WITNESS];
    usePreferencesStore.setState({
      artOverrides: {
        [WITNESS_ORACLE]: {
          scryfallId: FULL_ART_WITNESS.id,
          setCode: "sld",
          collectorNumber: "1522★",
        },
      },
    });
    expect(place(witness, faceUrl(FULL_ART_WITNESS), rows)).toBe(false);
    usePreferencesStore.setState({
      artOverrides: {
        [WITNESS_ORACLE]: {
          scryfallId: MODERN_WITNESS.id,
          setCode: "aa2",
          collectorNumber: "13",
        },
      },
    });
    expect(place(witness, faceUrl(MODERN_WITNESS), rows)).toBe(true);
  });

  it.each<PrintingEntry["frame"]>([null, "1993", "1997", "2003", "2015 future", "future"])(
    "rejects frame %s",
    (frame) => {
      const row = printing("old-frame", { frame });
      expect(place(card(), faceUrl(row), [row])).toBe(false);
    },
  );

  it("rejects a full-art printing", () => {
    const row = printing("full-art", { full_art: true });
    expect(place(card(), faceUrl(row), [row])).toBe(false);
  });

  it.each([
    ["extendedart"],
    ["showcase"],
    ["inverted"],
    ["leveler"],
    ["legendary", "showcase"],
    ["future-effect"],
  ].map((frame_effects) => ({ frame_effects })))("rejects art-moving frame effects %j", ({ frame_effects }) => {
    const row = printing("effect", { frame_effects });
    expect(place(card(), faceUrl(row), [row])).toBe(false);
  });

  it("rejects a borderless printing", () => {
    const row = printing("borderless", { border_color: "borderless" });
    expect(place(card(), faceUrl(row), [row])).toBe(false);
  });

  it.each<[string, { supertypes: string[]; core_types: string[]; subtypes: string[] }]>([
    ["The Restoration of Eiganjo", { supertypes: [], core_types: ["Enchantment"], subtypes: ["Saga"] }],
    ["Monk Class", { supertypes: [], core_types: ["Enchantment"], subtypes: ["Class"] }],
    ["Case of the Filched Falcon", { supertypes: [], core_types: ["Enchantment"], subtypes: ["Case"] }],
    ["Joraga Treespeaker", { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Druid"] }],
    ["Invasion of Zendikar", { supertypes: [], core_types: ["Battle"], subtypes: ["Siege"] }],
    ["Jace, the Mind Sculptor", { supertypes: [], core_types: ["Planeswalker"], subtypes: ["Jace"] }],
    ["Fire // Ice", { supertypes: [], core_types: ["Instant"], subtypes: [] }],
  ])("rejects %s by layout or type", (name, card_types) => {
    const object = card({
      name,
      card_types,
      power: name === "Joraga Treespeaker" ? 1 : null,
      toughness: name === "Joraga Treespeaker" ? 1 : null,
    });
    if (name === "Joraga Treespeaker") {
      const leveler = printing("leveler", { frame_effects: ["leveler"] });
      expect(place(object, faceUrl(leveler), [leveler])).toBe(false);
      return;
    }
    expect(place(object)).toBe(false);
  });

  it.each<[string, "Adventure" | "Flip" | "Transform" | "Modal"]>([
    ["Bonecrusher Giant // Stomp", "Adventure"],
    ["Budoka Gardener // Dokai, Weaver of Life", "Flip"],
    ["Delver of Secrets // Insectile Aberration", "Transform"],
    ["Agadeem's Awakening // Agadeem, the Undercrypt", "Modal"],
  ])("rejects %s with a stored alternate face", (name, layout_kind) => {
    const object = card({
      name,
      back_face: {
        name: name.split(" // ")[1]!,
        power: null,
        toughness: null,
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
        mana_cost: { type: "NoCost" },
        keywords: [],
        abilities: [],
        color: [],
        layout_kind,
      },
    });
    expect(place(object)).toBe(false);
  });

  it("rejects a melded permanent", () => {
    expect(place(card({ merge_kind: "Meld", merged_components: [1, 2] }))).toBe(false);
  });

  it("rejects the full-card battlefield display setting", () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    expect(place(card())).toBe(false);
  });

  it("rejects reduced motion", () => {
    setReducedMotion(true);
    expect(place(card())).toBe(false);
  });
});

describe("warmGrowPrintings", () => {
  it("loads the object's printings shard and swallows a failed read", async () => {
    const object = card();
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(object) }) });
    warmGrowPrintings(X);
    expect(scryfallMock.getCardPrintings).toHaveBeenCalledWith(LLANOWAR_ORACLE);
    scryfallMock.getCardPrintings.mockRejectedValueOnce(new Error("shard unavailable"));
    expect(() => warmGrowPrintings(X)).not.toThrow();
    await Promise.resolve();
  });
});

describe("growVerdict", () => {
  it("returns unknown while an otherwise growable card's printings are not resident", () => {
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(card()), battlefield: [X] }) });
    scryfallMock.resident.clear();
    expect(growVerdict(X, faceUrl(MODERN_ELVES))).toBe("unknown");
  });

  it("returns today for a face-down card even when its printings are not resident", () => {
    const object = card({ face_down: true });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(object), battlefield: [X] }) });
    scryfallMock.resident.clear();
    expect(growVerdict(X, faceUrl(MODERN_ELVES))).toBe("today");
  });

  it("returns grow when a resident printing matches the shown picture", () => {
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(card()), battlefield: [X] }) });
    scryfallMock.resident.clear();
    scryfallMock.resident.set(LLANOWAR_ORACLE, [MODERN_ELVES]);
    expect(growVerdict(X, faceUrl(MODERN_ELVES))).toBe("grow");
  });
});

describe("sameCardPicture", () => {
  const modern = MODERN_ELVES.faces[0]!;
  const witness = MODERN_WITNESS.faces[0]!;

  it("matches the same picture across normal and art crop sizes", () => {
    expect(sameCardPicture(modern.normal!, modern.art_crop!)).toBe(true);
  });

  it("rejects a different card's picture", () => {
    expect(sameCardPicture(modern.normal!, witness.normal!)).toBe(false);
  });

  it("rejects URLs that are not Scryfall card pictures", () => {
    expect(sameCardPicture(modern.normal!, `https://packs.example/cards/${MODERN_ELVES.id}.jpg`)).toBe(false);
    expect(sameCardPicture(`blob:${modern.art_crop!}`, modern.art_crop!)).toBe(false);
  });
});
