import { act, cleanup, render } from "@testing-library/react";
import { Scene, Texture } from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { BOARD_LAND_MS, BOARD_LAND_PRESS_MS } from "../../../../animation/boardMotion.ts";
import { TEXT_GONE_AT } from "../../../../animation/growMotion.ts";
import type { PrintingEntry } from "../../../../services/scryfall.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../../stores/preferencesStore.ts";
import { PermanentCard } from "../../../board/PermanentCard.tsx";
import { buildGameObject, buildObjectMap } from "../../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../../test/factories/gameStateFactory.ts";
import { CastArcAnimation } from "../../CastArcAnimation.tsx";
import { createCardFlight, restingState } from "../cardFlight.ts";
import { createGrowTile, type GrowPaint } from "../growTile.ts";

const X = 7;
const ORACLE = "68954295-54e3-4303-a6bc-fc4547a4e3a3";
const PRINT_ID = "8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b";
const NORMAL_URL = `https://cards.scryfall.io/normal/front/8/f/${PRINT_ID}.jpg?1783905591`;
const ART_CROP_URL = `https://cards.scryfall.io/art_crop/front/8/f/${PRINT_ID}.jpg?1783905591`;
const NEW_ART_URL = "https://cards.scryfall.io/art_crop/front/0/5/05c1ce9a-2d66-4815-aead-91257fe1ff74.jpg";
const FROM = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
const TO = { x: 500, y: 400, w: 100, h: 80, angleDeg: 0 };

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

vi.mock("../../ResolvedAnimationImage.tsx", () => ({
  ResolvedAnimationImage: () => <img src={NORMAL_URL} alt="" />,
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

function flushAnimationFrame(now = 0): void {
  const pending = frames;
  frames = [];
  for (const callback of pending) callback(now);
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 20; turn++) await Promise.resolve();
}

function markLoaded(img: HTMLImageElement): void {
  Object.defineProperty(img, "complete", { configurable: true, value: true });
  Object.defineProperty(img, "naturalWidth", { configurable: true, value: 1000 });
}

function paintedGrowPicture(): HTMLElement {
  const picture = document.querySelector<HTMLElement>("[data-grow-tile]");
  expect(picture).toBeVisible();
  return picture!;
}

function mountTile() {
  const { container } = render(<PermanentCard objectId={X} />);
  const tile = container.querySelector<HTMLElement>(`[data-permanent-card="${X}"]`);
  if (!tile) throw new Error("expected the mounted permanent's tile");
  expect(tile.classList.contains("permanent-card-art-crop")).toBe(true);
  tile.style.width = `${TO.w}px`;
  tile.style.height = `${TO.h}px`;
  Object.defineProperty(tile, "offsetWidth", { configurable: true, value: TO.w });
  Object.defineProperty(tile, "offsetHeight", { configurable: true, value: TO.h });
  const art = tile.querySelector<HTMLImageElement>("img.object-cover");
  if (!art) throw new Error("expected the tile's art image");
  markLoaded(art);
  return { tile, art };
}

function mountClassicFlight(complete: () => void) {
  const { unmount } = render(<CastArcAnimation
    snapshot={{ objectId: X, cardName: "Llanowar Elves", faceIndex: 0, isToken: false }}
    mode="resolve-permanent"
    board={{ objectId: X, ownerId: 0, snapshotSeq: 1, from: FROM, aim: () => TO,
      accepts: () => true, stillThere: () => true, endFace: null }}
    onComplete={complete}
  />);
  const shell = document.querySelector<HTMLElement>("[data-board-card-flight]");
  expect(shell).toBeInTheDocument();
  // The arrival card back also renders an image. This flight grows the departing face.
  const departure = shell!.querySelector<HTMLImageElement>(`img[src="${NORMAL_URL}"]`);
  expect(departure).toBeInTheDocument();
  markLoaded(departure!);
  return {
    frame: (ms: number) => act(() => flushAnimationFrame(ms)),
    fullCardVisible: () => shell!.style.visibility === "visible",
    dispose: unmount,
  };
}

function mountWebGlFlight(tile: HTMLElement, complete: () => void) {
  const face = document.createElement("img");
  face.src = NORMAL_URL;
  const scene = new Scene();
  const flight = createCardFlight({
    scene, backTexture: new Texture(), placeholderTexture: new Texture(),
    canvasOrigin: () => new DOMRect(0, 0, 1000, 800),
  }, {
    objectId: X, route: { from: "Stack", to: "Battlefield", ownerId: 0 },
    from: restingState(FROM, "none"), front: new Texture(face), back: null, flip: "none",
    pace: 1, delayMs: 0, wash: null, rest: null, tier: "reduced",
    aim: () => ({ kind: "own", el: tile, pose: TO, opacity: 1, faceImagesSettled: true }),
    committed: () => true,
    board: { mode: "resolve-permanent", complete, signal: new AbortController().signal },
    onRelease: (reason) => { if (reason === "land") complete(); },
  });
  return {
    frame: (ms: number) => { flight.update(ms); },
    fullCardVisible: () => scene.getObjectByName("card-flight")?.visible,
    dispose: () => flight.dispose(true),
  };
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
    const { tile } = mountTile();

    const face = document.createElement("img");
    face.src = NORMAL_URL;
    const grow = createGrowTile(X, face);
    if (!grow) throw new Error("expected the card to grow into its tile");
    expect(grow.poll()).toBe("wait");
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

  it.each(["Classic", "WebGL"])("%s falls back if art changes before a frame conceals the text", async (renderer) => {
    const { tile, art } = mountTile();
    tile.style.visibility = "hidden";
    const complete = vi.fn();
    const flight = renderer === "Classic" ? mountClassicFlight(complete) : mountWebGlFlight(tile, complete);

    try {
      flight.frame(0);
      await settle();
      const takeoff = 16;
      flight.frame(takeoff);
      flight.frame(takeoff + BOARD_LAND_MS * (TEXT_GONE_AT - 0.01));
      const picture = paintedGrowPicture();
      const textPlate = picture.firstElementChild?.lastElementChild as HTMLElement;
      expect(Number(textPlate.style.opacity)).toBeLessThan(1);
      expect(flight.fullCardVisible()).toBe(false);

      art.src = NEW_ART_URL;
      flight.frame(takeoff + BOARD_LAND_MS * (TEXT_GONE_AT + 0.01));
      expect(picture.isConnected).toBe(false);
      expect(flight.fullCardVisible()).toBe(true);
    } finally {
      flight.dispose();
    }
  });

  it.each([
    ["Classic", "just after the text is concealed", TEXT_GONE_AT + 0.01],
    ["WebGL", "just after the text is concealed", TEXT_GONE_AT + 0.01],
    ["Classic", "at 65% of travel", 0.65],
    ["WebGL", "at 65% of travel", 0.65],
  ] as const)("%s keeps the grow picture through unveil when art changes %s", async (renderer, _phase, t) => {
    const { tile, art } = mountTile();
    tile.style.visibility = "hidden";
    const complete = vi.fn();
    const flight = renderer === "Classic" ? mountClassicFlight(complete) : mountWebGlFlight(tile, complete);

    try {
      flight.frame(0);
      await settle();
      const takeoff = 16;
      const touchdown = takeoff + BOARD_LAND_MS;
      const end = touchdown + BOARD_LAND_PRESS_MS;
      flight.frame(takeoff);
      const beforeChange = takeoff + BOARD_LAND_MS * t;
      flight.frame(beforeChange);
      const picture = paintedGrowPicture();
      const printedFace = picture.firstElementChild as HTMLElement;
      const textPlate = printedFace.lastElementChild as HTMLElement;
      expect(printedFace.style.opacity).toBe("1");
      expect(textPlate.style.opacity).toBe("1");
      expect(flight.fullCardVisible()).toBe(false);

      art.src = NEW_ART_URL;
      for (const ms of [beforeChange + 1, touchdown - 1, touchdown, end - 1]) {
        flight.frame(ms);
        await settle();
        expect(flight.fullCardVisible()).toBe(false);
        expect(document.querySelector("[data-grow-tile]")).toBe(picture);
      }
      expect(complete).not.toHaveBeenCalled();
      flight.frame(end);
      expect(flight.fullCardVisible()).toBe(false);
      expect(complete).toHaveBeenCalledTimes(1);
      expect(picture.lastElementChild?.querySelector("img.object-cover")).toHaveAttribute("src", ART_CROP_URL);

      // The release owner unveils the mounted tile in a later commit.
      flushAnimationFrame(end + 1);
      expect(picture.isConnected).toBe(true);
      expect(flight.fullCardVisible()).not.toBe(true);
      tile.style.visibility = "";
      await settle();
      flushAnimationFrame(end + 2);
      expect(picture.isConnected).toBe(false);
      expect(flight.fullCardVisible()).not.toBe(true);
      expect(art).toBeVisible();
      expect(art.src).toBe(NEW_ART_URL);
      expect(complete).toHaveBeenCalledTimes(1);
    } finally {
      flight.dispose();
    }
  });
});
