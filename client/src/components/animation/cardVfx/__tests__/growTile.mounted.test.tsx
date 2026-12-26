import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { PrintingEntry } from "../../../../services/scryfall.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../../stores/preferencesStore.ts";
import { PermanentCard } from "../../../board/PermanentCard.tsx";
import { buildGameObject, buildObjectMap } from "../../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../../test/factories/gameStateFactory.ts";
import { createGrowTile, type GrowPaint } from "../growTile.ts";

const X = 7;
const ORACLE = "68954295-54e3-4303-a6bc-fc4547a4e3a3";
const PRINT_ID = "8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b";
const NORMAL_URL = `https://cards.scryfall.io/normal/front/8/f/${PRINT_ID}.jpg?1783905591`;
const ART_CROP_URL = `https://cards.scryfall.io/art_crop/front/8/f/${PRINT_ID}.jpg?1783905591`;

const MODERN_ELVES: PrintingEntry = {
  id: PRINT_ID,
  set: "m19",
  set_name: "Core Set 2019",
  collector_number: "314",
  released_at: "2018-07-13",
  border_color: "black",
  frame: "2015",
  frame_effects: [],
  full_art: false,
  faces: [{ normal: NORMAL_URL, art_crop: ART_CROP_URL }],
};

const scryfallMock = vi.hoisted(() => ({
  resident: new Map<string, PrintingEntry[]>(),
  layouts: new Map<string, string>(),
}));

vi.mock("../../../../services/scryfall.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../../services/scryfall.ts")>();
  return {
    ...actual,
    residentOraclePrintings: (oracleId: string) => scryfallMock.resident.get(oracleId),
    residentCardLayoutSync: (oracleId: string) => scryfallMock.layouts.get(oracleId) ?? null,
    getCardPrintings: vi.fn(async () => [] as PrintingEntry[]),
  };
});

vi.mock("../../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({
    src: ART_CROP_URL,
    isLoading: false,
    isRotated: false,
    isFlip: false,
    advanceFailedSource: vi.fn(),
  }),
  useCardBackImage: () => ({ src: "/card-back.png", isLoading: false, advanceFailedSource: vi.fn() }),
}));

vi.mock("../../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

function pose(overrides: Partial<GrowPaint> = {}): GrowPaint {
  return {
    x: 500,
    y: 400,
    angleDeg: 0,
    scaleX: 1,
    scaleY: 1,
    flip: 0,
    t: 0.5,
    progress: 0.5 ** 1.6,
    from: { w: 63, h: 88 },
    toWidth: 100,
    ...overrides,
  };
}

const originalGetContext = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, "getContext");
let frames: FrameRequestCallback[] = [];

function flushAnimationFrame(): void {
  const pending = frames;
  frames = [];
  for (const callback of pending) callback(0);
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 20; turn++) await Promise.resolve();
}

beforeEach(() => {
  usePreferencesStore.setState({
    battlefieldCardDisplay: "art_crop",
    showOwnerPrintings: true,
    artChain: [],
    artOverrides: {},
  });
  scryfallMock.resident.clear();
  scryfallMock.resident.set(ORACLE, [MODERN_ELVES]);
  scryfallMock.layouts.clear();
  scryfallMock.layouts.set(ORACLE, "normal");
  const object = buildGameObject({
    id: X,
    zone: "Battlefield",
    name: "Llanowar Elves",
    power: 1,
    base_power: 1,
    toughness: 1,
    base_toughness: 1,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Druid"] },
    mana_cost: { type: "Cost", shards: ["Green"], generic: 0 },
    printed_ref: { oracle_id: ORACLE, face_name: "Llanowar Elves" },
  });
  useGameStore.setState({
    gameState: buildGameState({ objects: buildObjectMap(object), battlefield: [X] }),
  });
  Object.defineProperty(HTMLCanvasElement.prototype, "getContext", {
    configurable: true,
    writable: true,
    value: () => null,
  });
  frames = [];
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    frames.push(callback);
    return frames.length;
  });
  vi.stubGlobal("cancelAnimationFrame", () => {});
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  if (originalGetContext) Object.defineProperty(HTMLCanvasElement.prototype, "getContext", originalGetContext);
  else Reflect.deleteProperty(HTMLCanvasElement.prototype, "getContext");
});

describe("grow tile over a mounted PermanentCard", () => {
  it("grows into the real art tile and hands it over once the tile is visible", async () => {
    const { container } = render(<PermanentCard objectId={X} />);
    const tile = container.querySelector<HTMLElement>(`[data-permanent-card="${X}"]`);
    if (!tile) throw new Error("expected the mounted permanent's tile");
    expect(tile.classList.contains("permanent-card-art-crop")).toBe(true);
    tile.style.width = "100px";
    tile.style.height = "80px";
    Object.defineProperty(tile, "offsetWidth", { configurable: true, value: 100 });
    Object.defineProperty(tile, "offsetHeight", { configurable: true, value: 80 });
    const art = tile.querySelector<HTMLImageElement>("img.object-cover");
    if (!art) throw new Error("expected the tile's art image");
    Object.defineProperty(art, "complete", { configurable: true, value: true });
    Object.defineProperty(art, "naturalWidth", { configurable: true, value: 1000 });

    const face = document.createElement("img");
    face.src = NORMAL_URL;
    const grow = createGrowTile(X, face);
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    flushAnimationFrame();
    await settle();
    expect(grow.poll()).toBe("grow");
    expect(grow.paint(pose())).toBe("drawn");
    const overlay = document.querySelector<HTMLElement>("[data-grow-tile]");
    expect(overlay).not.toBeNull();
    expect(overlay?.querySelector('[data-card-label="name"]')?.textContent).toContain("Llanowar Elves");
    expect(overlay?.querySelector("[data-permanent-pt]")).not.toBeNull();

    expect(grow.paint(pose({ t: 1, progress: 1 }))).toBe("drawn");
    grow.finish();
    flushAnimationFrame();
    expect(document.querySelector("[data-grow-tile]")).toBeNull();
    expect(tile.isConnected).toBe(true);
  });
});
