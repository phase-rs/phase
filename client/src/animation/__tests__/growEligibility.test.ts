import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject } from "../../adapter/types.ts";
import type { PrintingEntry } from "../../services/scryfall.ts";
import { useConnectivityStore } from "../../stores/connectivityStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import {
  canPrepareGrow, type GrowVerdict, growVerdict, sameCardPicture, useGrowWarmEnabled, warmGrowPrintings,
} from "../growEligibility.ts";

const scryfallMock = vi.hoisted(() => ({
  resident: new Map<string, PrintingEntry[]>(),
  layouts: new Map<string, string>(),
  getCardPrintings: vi.fn(async (_oracleId: string) => [] as PrintingEntry[]),
}));

vi.mock("../../services/scryfall.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/scryfall.ts")>();
  return {
    ...actual,
    residentOraclePrintings: (oracleId: string) => scryfallMock.resident.get(oracleId),
    residentCardLayoutSync: (oracleId: string) => scryfallMock.layouts.get(oracleId) ?? null,
    getCardPrintings: scryfallMock.getCardPrintings,
  };
});

const X = 7;
const LLANOWAR_ORACLE = "68954295-54e3-4303-a6bc-fc4547a4e3a3";
const ATRAXA_ORACLE = "2f1c5d7e-6a4b-4c8d-9e0f-1a2b3c4d5e6f";
const WITNESS_ORACLE = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
const HEXDRINKER_ORACLE = "69bc2afd-9f53-47f2-b9c8-f12732784e10";
const GOLEM_ORACLE = "82caf3e2-da42-4851-b4db-546e2403c4bf";
const SPACECRAFT_ORACLE = "db0894e1-2644-48d4-8de4-8cc43e940bc1";
const PLANET_ORACLE = "70d35dbd-1d91-4a2a-a643-6870d168f4f5";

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
): GrowVerdict {
  useGameStore.setState({
    gameState: buildGameState({
      objects: buildObjectMap(object),
      battlefield: [object.id],
    }),
  });
  scryfallMock.resident.clear();
  const oracleId = object.printed_ref?.oracle_id.toLowerCase();
  if (oracleId && printings) scryfallMock.resident.set(oracleId, [...printings]);
  return growVerdict(object.id, shown);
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
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  usePreferencesStore.setState({
    battlefieldCardDisplay: "art_crop",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
    showOwnerPrintings: true,
    artChain: [],
    artOverrides: {},
  });
  setReducedMotion(false);
  scryfallMock.getCardPrintings.mockClear();
  scryfallMock.layouts.clear();
  scryfallMock.layouts.set(LLANOWAR_ORACLE, "normal");
  scryfallMock.layouts.set(ATRAXA_ORACLE, "normal");
  scryfallMock.layouts.set(WITNESS_ORACLE, "normal");
});

afterEach(() => {
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  useGameStore.getState().reset();
  setReducedMotion(false);
});

describe("growVerdict with a shown image", () => {
  it("allows a plain modern-frame Llanowar Elves shown for any seat with the default art settings", () => {
    expect(place(card({ owner: 1, controller: 1 }))).toBe("grow");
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
    expect(place(atraxa, faceUrl(LEGENDARY_ATRAXA), [LEGENDARY_ATRAXA])).toBe("grow");
  });

  it("allows a token copy that shows a card picture", () => {
    expect(place(card({ is_token: true, display_source: "Card" }))).toBe("grow");
  });

  it("ignores the query string when matching the picture", () => {
    expect(place(card(), `${faceUrl(MODERN_ELVES)}?cache=bust`)).toBe("grow");
  });

  it("rejects an absent object", () => {
    useGameStore.setState({ gameState: buildGameState({ objects: {} }) });
    expect(growVerdict(X, faceUrl(MODERN_ELVES))).toBe("today");
  });

  it("rejects a face-down Llanowar Elves", () => {
    expect(place(card({ face_down: true }))).toBe("today");
  });

  it("rejects a Soldier token shown with its token picture", () => {
    const soldier = card({
      name: "Soldier",
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Soldier"] },
      is_token: true,
      display_source: "Token",
      printed_ref: null,
    });
    expect(place(soldier, "https://cards.scryfall.io/normal/front/1/1/soldier.jpg", null)).toBe("today");
  });

  it("rejects when the printed identity is unknown", () => {
    const object = card({ name: "Unlisted Card", printed_ref: null });
    expect(place(object, faceUrl(MODERN_ELVES), null)).toBe("today");
  });

  it("rejects a foreign-language or custom URL", () => {
    expect(place(card(), "https://cards.scryfall.io/normal/front/9/e/foreign-witness.jpg?1")).toBe("today");
    expect(place(card(), "blob:https://cards.scryfall.io/normal/front/8/f/8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b.jpg")).toBe("today");
    expect(place(card(), "https://packs.example/cards/8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b.jpg")).toBe("today");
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
    expect(place(witness, faceUrl(FULL_ART_WITNESS), rows)).toBe("today");
    usePreferencesStore.setState({
      artOverrides: {
        [WITNESS_ORACLE]: {
          scryfallId: MODERN_WITNESS.id,
          setCode: "aa2",
          collectorNumber: "13",
        },
      },
    });
    expect(place(witness, faceUrl(MODERN_WITNESS), rows)).toBe("grow");
  });

  it.each<PrintingEntry["frame"]>([null, "1993", "1997", "2003", "2015 future", "future"])(
    "rejects frame %s",
    (frame) => {
      const row = printing("old-frame", { frame });
      expect(place(card(), faceUrl(row), [row])).toBe("today");
    },
  );

  it("rejects a full-art printing", () => {
    const row = printing("full-art", { full_art: true });
    expect(place(card(), faceUrl(row), [row])).toBe("today");
  });

  it.each([
    ["extendedart"],
    ["showcase"],
    ["inverted"],
    ["legendary", "showcase"],
    ["future-effect"],
  ].map((frame_effects) => ({ frame_effects })))("rejects art-moving frame effects %j", ({ frame_effects }) => {
    const row = printing("effect", { frame_effects });
    expect(place(card(), faceUrl(row), [row])).toBe("today");
  });

  it("rejects a borderless printing", () => {
    const row = printing("borderless", { border_color: "borderless" });
    expect(place(card(), faceUrl(row), [row])).toBe("today");
  });

  it.each<[string, Partial<GameObject>]>([
    ["The Restoration of Eiganjo", {
      power: null,
      base_power: null,
      toughness: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Saga"] },
      color: ["White"],
      base_color: ["White"],
    }],
    ["Monk Class", {
      power: null,
      base_power: null,
      toughness: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Class"] },
      color: ["Blue", "White"],
      base_color: ["Blue", "White"],
    }],
    ["Case of the Filched Falcon", {
      power: null,
      base_power: null,
      toughness: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Case"] },
      color: ["Blue"],
      base_color: ["Blue"],
    }],
    ["Invasion of Zendikar", {
      power: null,
      base_power: null,
      toughness: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Battle"], subtypes: ["Siege"] },
      color: ["Green"],
      base_color: ["Green"],
    }],
    ["Jace, the Mind Sculptor", {
      power: null,
      base_power: null,
      toughness: null,
      base_toughness: null,
      loyalty: 3,
      card_types: { supertypes: ["Legendary"], core_types: ["Planeswalker"], subtypes: ["Jace"] },
      color: ["Blue"],
      base_color: ["Blue"],
    }],
    ["Fire // Ice", {
      power: null,
      base_power: null,
      toughness: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
      color: ["Red", "Blue"],
      base_color: ["Red", "Blue"],
    }],
  ])("rejects %s by type", (name, overrides) => {
    expect(place(card({ name, ...overrides }))).toBe("today");
  });

  it("rejects Hexdrinker, a leveler with a plain 2015 frame", () => {
    scryfallMock.layouts.set(HEXDRINKER_ORACLE, "leveler");
    const hexdrinker = card({
      name: "Hexdrinker",
      power: 2,
      base_power: 2,
      toughness: 1,
      base_toughness: 1,
      mana_cost: { type: "Cost", shards: ["Green"], generic: 0 },
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Snake"] },
      printed_ref: { oracle_id: HEXDRINKER_ORACLE, face_name: "Hexdrinker" },
    });
    const row = printing("hexdrinker", { set: "mh1", set_name: "Modern Horizons", collector_number: "168" });
    expect(place(hexdrinker, faceUrl(row), [row])).toBe("today");
  });

  it("rejects Boulderbranch Golem, a prototype card with a second cost and P/T", () => {
    scryfallMock.layouts.set(GOLEM_ORACLE, "prototype");
    const golem = card({
      name: "Boulderbranch Golem",
      power: 6,
      base_power: 6,
      toughness: 5,
      base_toughness: 5,
      mana_cost: { type: "Cost", shards: [], generic: 7 },
      card_types: { supertypes: [], core_types: ["Artifact", "Creature"], subtypes: ["Golem"] },
      color: [],
      base_color: [],
      printed_ref: { oracle_id: GOLEM_ORACLE, face_name: "Boulderbranch Golem" },
    });
    const row = printing("golem", { set: "bro", set_name: "The Brothers' War", collector_number: "197" });
    expect(place(golem, faceUrl(row), [row])).toBe("today");
  });

  it("rejects Debris Field Crusher, a Spacecraft with a station box below the text", () => {
    scryfallMock.layouts.set(SPACECRAFT_ORACLE, "normal");
    const spacecraft = card({
      name: "Debris Field Crusher",
      power: 1,
      base_power: 1,
      toughness: 5,
      base_toughness: 5,
      mana_cost: { type: "Cost", shards: ["Red"], generic: 4 },
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Spacecraft"] },
      color: ["Red"],
      base_color: ["Red"],
      printed_ref: { oracle_id: SPACECRAFT_ORACLE, face_name: "Debris Field Crusher" },
    });
    const row = printing("spacecraft", { set: "eoe", set_name: "Edge of Eternities", collector_number: "131" });
    expect(place(spacecraft, faceUrl(row), [row])).toBe("today");
  });

  it("rejects Adagia, Windswept Bastion, a Planet land with a station box", () => {
    scryfallMock.layouts.set(PLANET_ORACLE, "normal");
    const planet = card({
      name: "Adagia, Windswept Bastion",
      power: null,
      base_power: null,
      toughness: null,
      base_toughness: null,
      mana_cost: { type: "NoCost" },
      card_types: { supertypes: [], core_types: ["Land"], subtypes: ["Planet"] },
      color: [],
      base_color: [],
      printed_ref: { oracle_id: PLANET_ORACLE, face_name: "Adagia, Windswept Bastion" },
    });
    const row = printing("planet", { set: "eoe", set_name: "Edge of Eternities", collector_number: "250" });
    expect(place(planet, faceUrl(row), [row])).toBe("today");
  });

  it("rejects a printing whose card layout is not resident", () => {
    scryfallMock.layouts.delete(LLANOWAR_ORACLE);
    expect(place(card())).toBe("today");
  });

  type BackFace = NonNullable<GameObject["back_face"]>;
  it.each<[string, "Adventure" | "Flip" | "Transform" | "Modal", BackFace]>([
    ["Bonecrusher Giant", "Adventure", {
      name: "Stomp",
      power: null,
      toughness: null,
      card_types: { supertypes: [], core_types: ["Instant"], subtypes: ["Adventure"] },
      mana_cost: { type: "Cost", shards: ["Red"], generic: 1 },
      keywords: [],
      abilities: [],
      color: ["Red"],
    }],
    ["Budoka Gardener", "Flip", {
      name: "Dokai, Weaver of Life",
      power: 3,
      toughness: 3,
      card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Human", "Monk"] },
      mana_cost: { type: "NoCost" },
      keywords: [],
      abilities: [],
      color: ["Green"],
    }],
    ["Delver of Secrets", "Transform", {
      name: "Insectile Aberration",
      power: 3,
      toughness: 2,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Insect"] },
      mana_cost: { type: "NoCost" },
      keywords: [],
      abilities: [],
      color: ["Blue"],
    }],
    ["Agadeem's Awakening", "Modal", {
      name: "Agadeem, the Undercrypt",
      power: null,
      toughness: null,
      card_types: { supertypes: [], core_types: ["Land"], subtypes: [] },
      mana_cost: { type: "NoCost" },
      keywords: [],
      abilities: [],
      color: [],
    }],
  ])("rejects %s with a stored %s alternate face", (name, layout_kind, backFace) => {
    const object = card({
      name,
      back_face: { ...backFace, layout_kind },
    });
    expect(place(object)).toBe("today");
  });

  it("rejects a melded permanent", () => {
    expect(place(card({ merge_kind: "Meld", merged_components: [1, 2] }))).toBe("today");
  });

  it("rejects the full-card battlefield display setting", () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    expect(place(card())).toBe("today");
  });

  it("rejects reduced motion", () => {
    setReducedMotion(true);
    expect(place(card())).toBe("today");
  });
});

describe("warmGrowPrintings", () => {
  it("loads the object's printings shard and swallows a failed read", async () => {
    const object = card();
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(object) }) });
    await expect(warmGrowPrintings(X)).resolves.toBeUndefined();
    expect(scryfallMock.getCardPrintings.mock.calls[0]?.[0]).toBe(LLANOWAR_ORACLE);
    scryfallMock.getCardPrintings.mockRejectedValueOnce(new Error("shard unavailable"));
    await expect(warmGrowPrintings(X)).resolves.toBeUndefined();
  });
});

describe("growVerdict", () => {
  it("rejects a card before its picture arrives when all resident printings have incompatible frames", () => {
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(card()) }) });
    scryfallMock.resident.set(LLANOWAR_ORACLE, [printing("old-frame", { frame: "1997" })]);
    expect(growVerdict(X, undefined)).toBe("today");
  });

  it("returns unknown while an otherwise growable card's printings are not resident", () => {
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(card()), battlefield: [X] }) });
    scryfallMock.resident.clear();
    expect(growVerdict(X, faceUrl(MODERN_ELVES))).toBe("unknown");
  });

  it("skips the Grow takeoff wait for missing printings in Work Offline", () => {
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(card()), battlefield: [X] }) });
    scryfallMock.resident.clear();
    useConnectivityStore.setState({ forcedOffline: true });
    expect(canPrepareGrow(X, "resolve-permanent")).toBe(false);
    expect(growVerdict(X, faceUrl(MODERN_ELVES))).toBe("today");
  });

  it("skips the Grow takeoff wait in Work Offline even with a matching resident printing", () => {
    useConnectivityStore.setState({ forcedOffline: true });
    expect(place(card())).toBe("today");
    expect(growVerdict(X, undefined)).toBe("today");
    expect(canPrepareGrow(X, "resolve-permanent")).toBe(false);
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

describe("useGrowWarmEnabled", () => {
  it("stops speculative warming in Work Offline and resumes when online", () => {
    const { result, unmount } = renderHook(() => useGrowWarmEnabled());
    expect(result.current).toBe(true);
    act(() => useConnectivityStore.setState({ forcedOffline: true }));
    expect(result.current).toBe(false);
    act(() => useConnectivityStore.setState({ forcedOffline: false }));
    expect(result.current).toBe(true);
    unmount();
  });

  it("is false when VFX quality is minimal", () => {
    const { result, unmount } = renderHook(() => useGrowWarmEnabled());
    expect(result.current).toBe(true);
    act(() => {
      usePreferencesStore.setState({ vfxQuality: "minimal" });
    });
    expect(result.current).toBe(false);
    unmount();
  });
});
