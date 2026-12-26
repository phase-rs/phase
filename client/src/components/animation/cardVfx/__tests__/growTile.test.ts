// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject } from "../../../../adapter/types.ts";
import { NAME_SWAP, TEXT_GONE_AT } from "../../../../animation/growMotion.ts";
import type { PrintingEntry } from "../../../../services/scryfall.ts";
import { useConnectivityStore } from "../../../../stores/connectivityStore.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../../test/factories/gameStateFactory.ts";
import { createGrowTile, type GrowPaint } from "../growTile.ts";

const scryfallMock = vi.hoisted(() => ({
  resident: new Map<string, PrintingEntry[]>(),
  layouts: new Map<string, string>(),
  getCardPrintings: vi.fn(async (_oracleId: string) => [] as PrintingEntry[]),
}));

vi.mock("../../../../services/scryfall.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../../services/scryfall.ts")>();
  return {
    ...actual,
    residentOraclePrintings: (oracleId: string) => scryfallMock.resident.get(oracleId),
    residentCardLayoutSync: (oracleId: string) => scryfallMock.layouts.get(oracleId) ?? null,
    getCardPrintings: scryfallMock.getCardPrintings,
  };
});

const X = 7;
const ORACLE = "68954295-54e3-4303-a6bc-fc4547a4e3a3";
const ORNITHOPTER_ORACLE = "a3a98bc9-caa0-49b7-951c-fe4e4f54e4ba";
const PRINT_ID = "8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b";
const NORMAL_URL = `https://cards.scryfall.io/normal/front/8/f/${PRINT_ID}.jpg?1783905591`;
const ART_CROP_URL = `https://cards.scryfall.io/art_crop/front/8/f/${PRINT_ID}.jpg?1783905591`;
const OTHER_ID = "05c1ce9a-2d66-4815-aead-91257fe1ff74";
const OTHER_ART_CROP_URL = `https://cards.scryfall.io/art_crop/front/8/f/${OTHER_ID}.jpg?1783905591`;
const TILE_W = 100;
const TILE_H = 80;
const HANDOVER_MAX_FRAMES = 30;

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

const MODERN_ELVES = printing(PRINT_ID);

function card(overrides: Partial<GameObject> = {}): GameObject {
  return buildGameObject({
    id: X,
    zone: "Battlefield",
    name: "Llanowar Elves",
    power: 1,
    base_power: 1,
    toughness: 1,
    base_toughness: 1,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Druid"] },
    color: ["Green"],
    base_color: ["Green"],
    mana_cost: { type: "Cost", shards: ["Green"], generic: 0 },
    printed_ref: { oracle_id: ORACLE, face_name: "Llanowar Elves" },
    ...overrides,
  });
}

function placeCard(object: GameObject = card(), printings: readonly PrintingEntry[] | null = [MODERN_ELVES]): void {
  useGameStore.setState({
    gameState: buildGameState({
      objects: buildObjectMap(object),
      battlefield: [object.id],
    }),
  });
  scryfallMock.resident.clear();
  const oracleId = object.printed_ref?.oracle_id.toLowerCase();
  if (oracleId && printings) scryfallMock.resident.set(oracleId, [...printings]);
}

function makeFace(src = NORMAL_URL): HTMLImageElement {
  const face = document.createElement("img");
  face.src = src;
  return face;
}

interface TileOptions {
  id?: number;
  grouped?: boolean;
  artCropClass?: boolean;
  artSrc?: string;
  artLoaded?: boolean;
  nameText?: string;
  parentOpacity?: number;
  tileOpacity?: number;
}

function makeTile({
  id = X,
  grouped = false,
  artCropClass = true,
  artSrc = ART_CROP_URL,
  artLoaded = true,
  nameText = "Llanowar Elves",
  parentOpacity,
  tileOpacity,
}: TileOptions = {}) {
  const tile = document.createElement("div");
  const permanentId = grouped ? id + 100 : id;
  tile.dataset.permanentCard = String(permanentId);
  if (grouped) tile.dataset.groupedIds = `${permanentId} ${id}`;
  tile.dataset.objectId = String(id);
  if (artCropClass) tile.classList.add("permanent-card-art-crop");
  Object.assign(tile.style, { width: `${TILE_W}px`, height: `${TILE_H}px` });
  if (tileOpacity !== undefined) tile.style.opacity = String(tileOpacity);
  tile.dataset.box = `0,0,${TILE_W},${TILE_H}`;
  Object.defineProperty(tile, "offsetWidth", { configurable: true, value: TILE_W });
  Object.defineProperty(tile, "offsetHeight", { configurable: true, value: TILE_H });

  const header = document.createElement("div");
  header.dataset.box = "8,4,82,14";
  const name = document.createElement("span");
  name.dataset.cardLabel = "name";
  name.dataset.box = "10,5,60,12";
  name.style.fontSize = "11px";
  name.textContent = nameText;
  header.append(name);

  const artWrap = document.createElement("div");
  artWrap.dataset.box = "6,18,88,44";
  artWrap.style.borderTopLeftRadius = "6px";
  const art = document.createElement("img");
  art.className = "object-cover";
  art.src = artSrc;
  art.dataset.box = "6,18,88,44";
  Object.defineProperty(art, "complete", { configurable: true, value: artLoaded });
  Object.defineProperty(art, "naturalWidth", { configurable: true, value: artLoaded ? 1000 : 0 });
  artWrap.append(art);

  const pt = document.createElement("div");
  pt.dataset.permanentPt = "";
  pt.dataset.objectId = String(id);
  pt.dataset.box = "76,64,18,12";

  const icon = document.createElement("button");
  icon.className = "permanent-keyword-trigger";
  icon.dataset.box = "7,7,10,10";

  tile.append(header, artWrap, pt, icon);
  if (parentOpacity === undefined) {
    document.body.append(tile);
  } else {
    const parent = document.createElement("div");
    parent.style.opacity = String(parentOpacity);
    parent.append(tile);
    document.body.append(parent);
  }
  return { tile, art, name, pt, icon };
}

function growPose(overrides: Partial<GrowPaint> = {}): GrowPaint {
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

const overlay = () => document.querySelector<HTMLElement>("[data-grow-tile]");
/** The picture the full-copy layer of the overlay shows at touchdown. */
const shownCopyArt = () => overlay()?.lastElementChild?.querySelector<HTMLImageElement>("img.object-cover") ?? null;

async function settle(): Promise<void> {
  for (let turn = 0; turn < 20; turn++) await Promise.resolve();
}

async function readyGrowTile(options: TileOptions = {}) {
  placeCard();
  const dom = makeTile(options);
  const grow = createGrowTile(X, makeFace());
  if (!grow) throw new Error("expected the card to grow into its tile");
  expect(grow.poll()).toBe("wait");
  await settle();
  expect(grow.poll()).toBe("grow");
  return { grow, ...dom };
}

const decodeMock = vi.fn<() => Promise<void>>();
const originalDecode = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, "decode");
const originalGetContext = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, "getContext");

let frames: FrameRequestCallback[] = [];

function flushAnimationFrame(): void {
  const pending = frames;
  frames = [];
  for (const callback of pending) callback(0);
}

beforeEach(() => {
  usePreferencesStore.setState({
    battlefieldCardDisplay: "art_crop",
    showOwnerPrintings: true,
    artChain: [],
    artOverrides: {},
  });
  scryfallMock.resident.clear();
  scryfallMock.layouts.clear();
  scryfallMock.layouts.set(ORACLE, "normal");
  scryfallMock.getCardPrintings.mockReset();
  scryfallMock.getCardPrintings.mockResolvedValue([]);
  decodeMock.mockReset();
  decodeMock.mockImplementation(() => Promise.resolve());
  Object.defineProperty(HTMLImageElement.prototype, "decode", {
    configurable: true,
    writable: true,
    value: decodeMock,
  });
  Object.defineProperty(HTMLCanvasElement.prototype, "getContext", {
    configurable: true,
    writable: true,
    value: () => null,
  });
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    const box = this instanceof HTMLElement ? this.dataset.box : undefined;
    if (!box) return new DOMRect(0, 0, 0, 0);
    const [left, top, width, height] = box.split(",").map(Number);
    return new DOMRect(left, top, width, height);
  });
  frames = [];
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    frames.push(callback);
    return frames.length;
  });
  vi.stubGlobal("cancelAnimationFrame", () => {});
});

afterEach(() => {
  useGameStore.getState().reset();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  if (originalDecode) Object.defineProperty(HTMLImageElement.prototype, "decode", originalDecode);
  else Reflect.deleteProperty(HTMLImageElement.prototype, "decode");
  if (originalGetContext) Object.defineProperty(HTMLCanvasElement.prototype, "getContext", originalGetContext);
  else Reflect.deleteProperty(HTMLCanvasElement.prototype, "getContext");
});

describe("createGrowTile", () => {
  it("returns null when the card flies as a full card", () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    placeCard();
    makeTile();
    expect(createGrowTile(X, makeFace())).toBeNull();
  });

  it("polls wait before decode and grow after the pictures decode", async () => {
    placeCard();
    makeTile();
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    decodeMock.mockImplementationOnce(() => gate);
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(overlay()).toBeNull();
    expect(grow.poll()).toBe("wait");
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(overlay()).not.toBeNull();
    release();
    await settle();
    expect(grow.poll()).toBe("grow");
  });

  it.each(["attachment", "badge", "label"] as const)(
    "rebuilds a grow picture when its %s changes before departure",
    async (part) => {
      const { grow, tile } = await readyGrowTile();
      const original = overlay();
      const marker = "Updated tile";
      if (part === "label") {
        tile.querySelector('[data-card-label="name"]')!.textContent = marker;
      } else if (part === "badge") {
        tile.querySelector(".permanent-keyword-trigger")!.textContent = marker;
      } else {
        const attachment = document.createElement("div");
        attachment.textContent = marker;
        tile.append(attachment);
      }
      expect(grow.poll()).toBe("wait");
      expect(original?.isConnected).toBe(false);
      await settle();
      expect(grow.poll()).toBe("grow");
      expect(overlay()?.textContent).toContain(marker);
      expect(grow.paint(growPose())).toBe("drawn");
    },
  );

  it("can rebuild after the outdated resting picture fails to decode", async () => {
    placeCard();
    const { name } = makeTile();
    decodeMock.mockRejectedValueOnce(new Error("outdated picture"));
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    name.textContent = "Updated tile";
    await settle();
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(grow.poll()).toBe("grow");
    expect(overlay()?.textContent).toContain("Updated tile");
  });

  it("inserts and measures a hidden grow copy before the first paint and removes it on disposal", async () => {
    placeCard();
    makeTile();
    const grow = createGrowTile(X, makeFace())!;
    const rect = vi.mocked(Element.prototype.getBoundingClientRect);
    rect.mockClear();

    expect(grow.poll()).toBe("wait");
    const copy = overlay();
    const measured = rect.mock.contexts.some((node) => node instanceof Element && copy?.contains(node));

    grow.dispose();
    expect(overlay()).toBeNull();
    await settle();
    expect(overlay()).toBeNull();
    expect(copy?.style.opacity).toBe("0");
    expect(measured).toBe(true);
  });

  it("waits for unknown printings, warms them once, and grows when they arrive", async () => {
    placeCard(card(), null);
    makeTile();
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    expect(scryfallMock.getCardPrintings).toHaveBeenCalledTimes(1);
    expect(scryfallMock.getCardPrintings.mock.calls[0]?.[0]).toBe(ORACLE);
    expect(grow.poll()).toBe("wait");
    expect(scryfallMock.getCardPrintings).toHaveBeenCalledTimes(1);
    scryfallMock.resident.set(ORACLE, [MODERN_ELVES]);
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(grow.poll()).toBe("grow");
  });

  it("turns today when the newly resident printings are not growable", () => {
    placeCard(card(), null);
    makeTile();
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    scryfallMock.resident.set(ORACLE, [{ ...MODERN_ELVES, full_art: true }]);
    expect(grow.poll()).toBe("today");
    expect(grow.poll()).toBe("today");
  });

  it.each(["resolves empty", "rejects"] as const)(
    "turns today when the printings read %s without a resident list",
    async (outcome) => {
      if (outcome === "rejects") scryfallMock.getCardPrintings.mockRejectedValueOnce(new Error("shard unavailable"));
      placeCard(card(), null);
      makeTile();
      const grow = createGrowTile(X, makeFace());
      if (!grow) throw new Error("expected the card to grow into its tile");
      expect(grow.poll()).toBe("wait");
      await settle();
      expect(grow.poll()).toBe("today");
      expect(grow.poll()).toBe("today");
      expect(scryfallMock.getCardPrintings).toHaveBeenCalledTimes(1);
    },
  );

  it("turns today when the tile is not an art crop", () => {
    placeCard();
    makeTile({ artCropClass: false });
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("today");
  });

  it("turns today when the tile shows a different picture", () => {
    placeCard();
    makeTile({ artSrc: OTHER_ART_CROP_URL });
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("today");
  });

  it("turns today after three polls with no tile in the DOM", () => {
    placeCard();
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    expect(grow.poll()).toBe("wait");
    expect(grow.poll()).toBe("today");
    expect(grow.poll()).toBe("today");
  });

  it("waits for a missing tile that appears and for an unloaded art image", async () => {
    placeCard();
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    expect(overlay()).toBeNull();

    const { art } = makeTile({ artLoaded: false });
    expect(grow.poll()).toBe("wait");
    expect(overlay()).toBeNull();

    Object.defineProperty(art, "complete", { configurable: true, value: true });
    Object.defineProperty(art, "naturalWidth", { configurable: true, value: 1000 });
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(overlay()).not.toBeNull();
    expect(grow.poll()).toBe("grow");
  });

  it("uses a grouped representative for the permanent", async () => {
    placeCard();
    makeTile({ grouped: true, nameText: "Grouped Llanowar" });
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(grow.poll()).toBe("grow");
    expect(overlay()?.textContent).toContain("Grouped Llanowar");
  });

  it("does not paint before it is built or while the card shows its back", async () => {
    placeCard();
    makeTile();
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.paint(growPose())).toBe("card");
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(grow.poll()).toBe("grow");
    expect(grow.paint(growPose({ flip: 0 }))).toBe("drawn");
    expect(grow.paint(growPose({ flip: Math.PI / 3 }))).toBe("drawn");
    expect(grow.paint(growPose({ flip: Math.PI * 0.6 }))).toBe("card");
  });

  it("strips live-tile markers from every copied layer", async () => {
    placeCard();
    const { tile, pt } = makeTile();
    tile.id = "live-tile";
    tile.dataset.exileGhost = "";
    tile.dataset.cardPreview = "";
    tile.dataset.testid = "live-tile";
    pt.id = "live-pt";
    pt.dataset.cardPreview = "";
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(grow.poll()).toBe("grow");
    expect(grow.paint(growPose())).toBe("drawn");
    const root = overlay();
    if (!root) throw new Error("expected the grow overlay");
    expect(root.hasAttribute("data-permanent-card")).toBe(false);
    expect(root.hasAttribute("data-object-id")).toBe(false);
    expect(root.querySelector(
      "[data-permanent-card], [data-object-id], [data-exile-ghost], [data-card-preview], [data-testid], #live-tile, #live-pt",
    )).toBeNull();
  });

  it("shows only the full tile copy at t = 1", async () => {
    const { grow } = await readyGrowTile();
    expect(grow.paint(growPose({ t: 0.5 }))).toBe("drawn");
    const root = overlay();
    if (!root) throw new Error("expected the grow overlay");
    expect(root.style.contain).toBe("layout style");
    const before = [...root.children] as HTMLElement[];
    expect(before.slice(0, -1).some((node) => node.style.display !== "none")).toBe(true);
    expect(before[before.length - 1].style.opacity).toBe("0");

    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    const after = [...root.children] as HTMLElement[];
    expect(after.slice(0, -1).every((node) => node.style.display === "none")).toBe(true);
    const full = after[after.length - 1];
    expect(full.style.opacity).toBe("1");
    expect(full.querySelector('[data-card-label="name"]')).not.toBeNull();
    expect(full.querySelector("[data-permanent-pt]")).not.toBeNull();
    expect(full.querySelector("img.object-cover")).not.toBeNull();
  });

  it("keeps the overlay solid until 0.88 in a dimmed area and follows its opacity from then on", async () => {
    const { grow } = await readyGrowTile({ parentOpacity: 0.82 });
    expect(grow.paint(growPose())).toBe("drawn");
    let root = overlay();
    if (!root) throw new Error("expected the grow overlay");
    expect(Number(root.style.opacity)).toBe(1);
    expect(grow.paint(growPose({ t: 0.88, progress: 0.88 ** 1.6 }))).toBe("drawn");
    root = overlay();
    if (!root) throw new Error("expected the grow overlay");
    expect(Number(root.style.opacity)).toBe(1);
    expect(grow.paint(growPose({ t: 0.94, progress: 0.94 ** 1.6 }))).toBe("drawn");
    root = overlay();
    if (!root) throw new Error("expected the grow overlay");
    expect(Number(root.style.opacity)).toBeCloseTo(1 + (0.82 - 1) * 0.5, 6);
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    root = overlay();
    if (!root) throw new Error("expected the grow overlay");
    expect(Number(root.style.opacity)).toBeCloseTo(0.82, 6);
  });

  it("takes a tapped tile's own opacity from 0.88 on, not the area above it", async () => {
    const { grow, tile } = await readyGrowTile();
    expect(grow.paint(growPose({ t: 0.5 }))).toBe("drawn");
    expect(Number(overlay()?.style.opacity)).toBe(1);
    // The tapped permanent settles to 0.85 after the copy was built.
    tile.style.opacity = "0.85";
    expect(grow.paint(growPose({ t: 0.87, progress: 0.87 ** 1.6 }))).toBe("drawn");
    expect(Number(overlay()?.style.opacity)).toBe(1);
    expect(grow.paint(growPose({ t: 0.99, progress: 0.99 ** 1.6 }))).toBe("drawn");
    expect(Number(overlay()?.style.opacity)).toBeCloseTo(1 + (0.85 - 1) * ((0.99 - 0.88) / (1 - 0.88)), 6);
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(Number(overlay()?.style.opacity)).toBeCloseTo(0.85, 6);
  });

  it("keeps a tile faded to zero transparent", async () => {
    const { grow } = await readyGrowTile({ parentOpacity: 0 });
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(Number(overlay()?.style.opacity)).toBe(0);
  });

  it("keeps growing at full opacity when the seat is held at takeoff", async () => {
    placeCard();
    const { tile } = makeTile({ parentOpacity: 0 });
    tile.parentElement!.dataset.seatHeld = "";
    const grow = createGrowTile(X, makeFace())!;
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(grow.poll()).toBe("grow");
    expect(grow.startTravel()).toBe(true);

    expect(grow.paint(growPose({ t: 0.94, progress: 0.94 ** 1.6 }))).toBe("drawn");
    expect(overlay()?.style.opacity).toBe("1");
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(overlay()?.style.opacity).toBe("1");
    grow.dispose();
  });

  it("keeps area dimming and tap fade when the seat becomes held through touchdown", async () => {
    const { grow, tile } = await readyGrowTile({ parentOpacity: 0.82, tileOpacity: 0.85 });
    const seat = document.createElement("div");
    tile.parentElement!.append(seat);
    seat.append(tile);
    expect(grow.startTravel()).toBe(true);
    expect(grow.paint(growPose())).toBe("drawn");

    seat.dataset.seatHeld = "";
    seat.style.opacity = "0";
    const restingOpacity = 0.82 * 0.85;
    expect(grow.paint(growPose({ t: 0.94, progress: 0.94 ** 1.6 }))).toBe("drawn");
    expect(Number(overlay()?.style.opacity)).toBeCloseTo(1 + (restingOpacity - 1) * 0.5, 6);
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(Number(overlay()?.style.opacity)).toBeCloseTo(restingOpacity, 6);
    grow.dispose();
  });

  it("reads every tile layout and style value before writing the overlay", async () => {
    const { grow, tile } = await readyGrowTile();
    const root = overlay();
    if (!root) throw new Error("expected the grow overlay");
    const seen: string[] = [];
    Object.defineProperty(tile, "offsetWidth", {
      configurable: true,
      get() {
        seen.push(root.style.display);
        return TILE_W;
      },
    });
    const computed = window.getComputedStyle.bind(window);
    vi.stubGlobal("getComputedStyle", (element: Element, pseudo?: string | null) => {
      if (element === tile) seen.push(root.style.display);
      return computed(element, pseudo);
    });
    expect(grow.paint(growPose({ t: 0.99, progress: 0.99 ** 1.6 }))).toBe("drawn");
    expect(seen.length).toBeGreaterThan(0);
    expect(seen.every((display) => display === "")).toBe(true);
  });

  it("watches tile mutations instead of serializing the tile's HTML every frame", async () => {
    const { grow, tile } = await readyGrowTile();
    let serialized = 0;
    Object.defineProperty(tile, "innerHTML", {
      configurable: true,
      get() {
        serialized++;
        return "";
      },
      set() {},
    });
    expect(grow.paint(growPose({ t: 0.5 }))).toBe("drawn");
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(serialized).toBe(0);
  });

  it("does not rebuild the copy when only the foil clock advances", async () => {
    const { grow, tile } = await readyGrowTile();
    const name = tile.querySelector('[data-card-label="name"]')!;
    const foil = document.createElement("span");
    foil.style.setProperty("--card-foil-time", "0");
    tile.append(foil);
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    const clone = vi.spyOn(Element.prototype, "cloneNode");
    foil.style.setProperty("--card-foil-time", "100");
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(clone).not.toHaveBeenCalled();
    name.textContent = "Changed Llanowar";
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(clone).toHaveBeenCalled();
  });

  it("does not rebuild the copy when the tile's own style changes", async () => {
    const { grow, tile } = await readyGrowTile();
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    const clone = vi.spyOn(Element.prototype, "cloneNode");
    // The tapped permanent's fade and turn write the tile's own inline style.
    tile.style.opacity = "0.9";
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    tile.style.opacity = "0.85";
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(clone).not.toHaveBeenCalled();
    tile.classList.add("tapped");
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(clone).toHaveBeenCalledTimes(1);
    const name = tile.querySelector('[data-card-label="name"]')!;
    name.textContent = "Changed Llanowar";
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(clone).toHaveBeenCalledTimes(2);
  });

  it("shows the cost plate for Ornithopter's printed {0}", async () => {
    const ornithopter = card({
      name: "Ornithopter",
      power: 0,
      base_power: 0,
      toughness: 2,
      base_toughness: 2,
      mana_cost: { type: "Cost", shards: [], generic: 0 },
      card_types: { supertypes: [], core_types: ["Artifact", "Creature"], subtypes: ["Thopter"] },
      color: [],
      base_color: [],
      printed_ref: { oracle_id: ORNITHOPTER_ORACLE, face_name: "Ornithopter" },
    });
    scryfallMock.layouts.set(ORNITHOPTER_ORACLE, "normal");
    placeCard(ornithopter);
    const { tile } = makeTile({ nameText: "Ornithopter" });
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(grow.poll()).toBe("grow");
    expect(grow.paint(growPose({ t: 0.5 }))).toBe("drawn");
    const root = overlay();
    const title = root?.children[4] as HTMLElement | undefined;
    expect((title?.children[1] as HTMLElement | undefined)?.style.opacity).toBe("1");
    tile.remove();
  });

  it("keeps the overlay while the tile is hidden and removes it once the tile is visible", async () => {
    const { grow, tile } = await readyGrowTile();
    tile.style.visibility = "hidden";
    grow.finish();
    expect(overlay()).not.toBeNull();
    const computed = vi.spyOn(globalThis, "getComputedStyle");
    flushAnimationFrame();
    expect(overlay()).not.toBeNull();
    expect(computed).not.toHaveBeenCalledWith(tile);
    tile.style.visibility = "visible";
    await settle();
    expect(computed).toHaveBeenCalledWith(tile);
    expect(overlay()).toBeNull();
  });

  it("removes the overlay after the handover frame cap while the tile stays hidden", async () => {
    const { grow, tile } = await readyGrowTile();
    tile.style.visibility = "hidden";
    grow.finish();
    for (let frame = 0; frame < HANDOVER_MAX_FRAMES; frame++) {
      flushAnimationFrame();
      expect(overlay()).not.toBeNull();
    }
    flushAnimationFrame();
    expect(overlay()).toBeNull();
  });

  it("holds the landed picture until the seat cover releases after unveil", async () => {
    const { grow, tile } = await readyGrowTile();
    const seat = document.createElement("div");
    tile.before(seat);
    seat.append(tile);
    seat.setAttribute("data-seat-held", "");
    seat.style.opacity = "0";
    tile.style.visibility = "hidden";
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    grow.finish();
    tile.style.visibility = "";
    await settle();
    flushAnimationFrame();
    expect(overlay()).not.toBeNull();

    seat.removeAttribute("data-seat-held");
    seat.style.opacity = "";
    flushAnimationFrame();
    expect(overlay()).toBeNull();
  });

  it("dispose removes the overlay", async () => {
    const { grow } = await readyGrowTile();
    expect(overlay()).not.toBeNull();
    grow.dispose();
    expect(overlay()).toBeNull();
  });

  it("dispose after finish leaves the overlay to the handover", async () => {
    const { grow, tile } = await readyGrowTile();
    tile.style.visibility = "hidden";
    grow.finish();
    flushAnimationFrame();
    expect(overlay()).not.toBeNull();
    grow.dispose();
    expect(overlay()).not.toBeNull();
    tile.style.visibility = "visible";
    await settle();
    expect(overlay()).toBeNull();
  });

  it("makes the copied keyword button inert without touching the tile", async () => {
    const { grow, tile, icon } = await readyGrowTile();
    expect(grow.paint(growPose())).toBe("drawn");
    const root = overlay();
    if (!root) throw new Error("expected the grow overlay");
    expect(root.hasAttribute("inert")).toBe(true);
    const copied = root.querySelector("button.permanent-keyword-trigger");
    expect(copied).not.toBeNull();
    expect(copied?.closest("[inert]")).toBe(root);
    expect(tile.closest("[inert]")).toBeNull();
    expect(icon.closest("[inert]")).toBeNull();
  });

  it("refuses and never paints when a picture fails to decode", async () => {
    let failed = false;
    decodeMock.mockImplementation(() => {
      if (failed) return Promise.resolve();
      failed = true;
      return Promise.reject(new Error("decode failed"));
    });
    placeCard();
    makeTile();
    const grow = createGrowTile(X, makeFace());
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
    await settle();
    expect(grow.poll()).toBe("today");
    expect(overlay()).toBeNull();
    expect(grow.paint(growPose())).toBe("card");
    expect(overlay()).toBeNull();
  });

  it.each(["face down", "another printing", "another aspect"] as const)(
    "goes stale and removes the picture when the tile turns %s in flight",
    async (change) => {
      const { grow, tile, art } = await readyGrowTile();
      const t = change === "face down" ? 0.5 : TEXT_GONE_AT / 2;
      expect(grow.paint(growPose({ t, progress: t ** 1.6 }))).toBe("drawn");
      if (change === "face down") {
        const down = card({ face_down: true });
        useGameStore.setState({
          gameState: buildGameState({ objects: buildObjectMap(down), battlefield: [X] }),
        });
        tile.dataset.faceDown = "true";
      } else if (change === "another printing") {
        art.src = OTHER_ART_CROP_URL;
      } else {
        tile.style.width = `${TILE_W * 2}px`;
        Object.defineProperty(tile, "offsetWidth", { configurable: true, value: TILE_W * 2 });
      }
      expect(grow.paint(growPose({ t: 0.6, progress: 0.6 ** 1.6 }))).toBe("stale");
      expect(overlay()).toBeNull();
      expect(grow.poll()).toBe("today");
    },
  );

  it.each([0.5, NAME_SWAP])("goes stale when the tile leaves the DOM after painting t=%s", async (t) => {
    const { grow, tile } = await readyGrowTile();
    expect(grow.paint(growPose({ t, progress: t ** 1.6 }))).toBe("drawn");
    tile.remove();
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("stale");
    expect(overlay()).toBeNull();
  });

  it("keeps the text gone when the same permanent gets a new tile", async () => {
    const { grow, tile } = await readyGrowTile();
    expect(grow.paint(growPose({ t: TEXT_GONE_AT, progress: TEXT_GONE_AT ** 1.6 }))).toBe("drawn");
    const root = overlay();
    const seat = document.createElement("div");
    seat.style.opacity = "0.5";
    document.body.append(seat);
    tile.remove();
    const replacement = makeTile({ artSrc: OTHER_ART_CROP_URL }).tile;
    seat.append(replacement);
    replacement.style.visibility = "hidden";

    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(overlay()).toBe(root);
    expect(root?.style.opacity).toBe("0.5");
    expect(shownCopyArt()?.src).toBe(ART_CROP_URL);
    grow.finish();
    replacement.style.visibility = "";
    await settle();
    expect(overlay()).toBeNull();
    seat.remove();
  });

  it("keeps the text gone when the same tile changes aspect during a refit", async () => {
    const { grow, tile } = await readyGrowTile();
    expect(grow.paint(growPose())).toBe("drawn");
    tile.style.width = `${TILE_W * 2}px`;
    expect(grow.paint(growPose({ t: 1, progress: 1, toWidth: TILE_W * 2 }))).toBe("drawn");
  });

  it("waits for a replacement tile that mounts during handover", async () => {
    const { grow, tile } = await readyGrowTile();
    tile.style.visibility = "hidden";
    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    grow.finish();
    tile.remove();
    const replacement = makeTile().tile;
    replacement.style.visibility = "hidden";
    flushAnimationFrame();
    expect(overlay()).not.toBeNull();

    replacement.style.visibility = "";
    flushAnimationFrame();
    expect(overlay()).toBeNull();
  });

  it("does not start a new grow copy offline even with known printing and loaded art", () => {
    placeCard();
    makeTile();
    const grow = createGrowTile(X, makeFace())!;
    useConnectivityStore.setState({ forcedOffline: true });
    try {
      expect(grow.poll()).toBe("today");
      expect(overlay()).toBeNull();
    } finally {
      useConnectivityStore.setState({ forcedOffline: false });
    }
  });

  it("goes stale when the tile's requested art src changes while its currentSrc still shows the old picture", async () => {
    const { grow, art } = await readyGrowTile();
    const t = TEXT_GONE_AT / 2;
    expect(grow.paint(growPose({ t, progress: t ** 1.6 }))).toBe("drawn");
    // The new picture is loading, so `currentSrc` is still the old one.
    Object.defineProperty(art, "currentSrc", { configurable: true, value: ART_CROP_URL });
    art.src = OTHER_ART_CROP_URL;
    expect(grow.paint(growPose({ t: 0.6, progress: 0.6 ** 1.6 }))).toBe("stale");
    expect(overlay()).toBeNull();
  });

  it("keeps the copy shown until a replacement copy's new picture decodes, then swaps it in", async () => {
    const { grow, art } = await readyGrowTile();
    expect(grow.paint(growPose({ t: 0.5 }))).toBe("drawn");
    expect(shownCopyArt()?.src).toBe(ART_CROP_URL);

    // The tile switches to a new URL for the same picture while it loads.
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    decodeMock.mockImplementation(() => gate);
    const next = `${ART_CROP_URL}?fresh=1`;
    Object.defineProperty(art, "currentSrc", { configurable: true, value: ART_CROP_URL });
    art.src = next;

    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    expect(decodeMock).toHaveBeenCalled();
    expect(shownCopyArt()?.src).toBe(ART_CROP_URL);

    release();
    await settle();
    expect(shownCopyArt()?.src).toBe(next);
  });

  it("keeps the copy shown when a replacement copy's new picture fails to decode", async () => {
    const { grow, art } = await readyGrowTile();
    expect(grow.paint(growPose({ t: 0.5 }))).toBe("drawn");
    expect(shownCopyArt()?.src).toBe(ART_CROP_URL);

    decodeMock.mockImplementation(() => Promise.reject(new Error("decode failed")));
    const next = `${ART_CROP_URL}?fresh=1`;
    Object.defineProperty(art, "currentSrc", { configurable: true, value: ART_CROP_URL });
    art.src = next;

    expect(grow.paint(growPose({ t: 1, progress: 1 }))).toBe("drawn");
    await settle();
    expect(shownCopyArt()?.src).toBe(ART_CROP_URL);
    expect(overlay()).not.toBeNull();
  });
});

it("updates a moving grow copy without writing identical layer styles", async () => {
  const { grow } = await readyGrowTile();
  grow.paint(growPose());
  const root = overlay()!;
  const card = root.firstElementChild as HTMLElement;
  const cardWidth = vi.spyOn(card.style, "width", "set");
  const cardClip = vi.spyOn(card.style, "clipPath", "set");
  const display = vi.spyOn(root.style, "display", "set");
  const transform = vi.spyOn(root.style, "transform", "set");
  expect(grow.paint(growPose({ x: 520 }))).toBe("drawn");
  expect(transform).toHaveBeenCalledTimes(1);
  for (const setter of [cardWidth, cardClip, display]) expect(setter).not.toHaveBeenCalled();
});
