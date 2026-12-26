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
import { viewportCardPose, type CardPose } from "../cardAnchors.ts";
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
    toWidth: TO.w,
    toHeight: TO.h,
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
  const { container, unmount } = render(<PermanentCard objectId={X} />);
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
  return { tile, art, unmount };
}

function mountClassicFlight(complete: () => void, aim: () => CardPose | null = () => TO) {
  const { unmount } = render(<CastArcAnimation
    snapshot={{ objectId: X, cardName: "Llanowar Elves", faceIndex: 0, isToken: false }}
    mode="resolve-permanent"
    board={{ objectId: X, ownerId: 0, snapshotSeq: 1, from: FROM, aim,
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

function mountWebGlFlight(tile: HTMLElement, complete: () => void, aim: () => CardPose | null = () => TO) {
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
    aim: () => {
      const pose = aim();
      return pose ? { kind: "own", el: tile, pose, opacity: 1, faceImagesSettled: true } : { kind: "hold" };
    },
    committed: () => true,
    board: { mode: "resolve-permanent", complete, signal: new AbortController().signal },
    onRelease: (reason) => { if (reason === "land") complete(); },
  });
  let active = true;
  return {
    frame(ms: number) {
      if (active && !flight.update(ms)) {
        active = false;
        flight.dispose(false);
      }
    },
    fullCardVisible: () => scene.getObjectByName("card-flight")?.visible,
    dispose() {
      if (active) flight.dispose(true);
      active = false;
    },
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
  // A handoff can still own a frame after the flight is gone. Drain it with no destination.
  flushAnimationFrame();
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
    await settle();
    expect(document.querySelector("[data-grow-tile]")).toBeNull();
    expect(tile.isConnected).toBe(true);
  });

  it.each((["Classic", "WebGL"] as const).flatMap((renderer) =>
    (["rebuilt", "folded", "reshaped", "covered", "swing-covered"] as const).map((change) => ({ renderer, change })),
  ))("$renderer restores the flying card before completing a $change landing", async ({ renderer, change }) => {
    const { tile, unmount } = mountTile();
    tile.style.visibility = "hidden";
    tile.getBoundingClientRect = () => new DOMRect(450, 360, TO.w, TO.h);
    const complete = vi.fn();
    // The mounted node is the flight's endpoint; it never follows a new node.
    const aim = () => tile.isConnected ? viewportCardPose(tile) : null;
    const flight = renderer === "Classic" ? mountClassicFlight(complete, aim) : mountWebGlFlight(tile, complete, aim);
    const takeoff = 16;
    const end = takeoff + BOARD_LAND_MS + BOARD_LAND_PRESS_MS;
    const seat = tile.parentElement!;

    try {
      flight.frame(0);
      await settle();
      flight.frame(takeoff);
      flight.frame(end - 1);
      const picture = paintedGrowPicture();
      expect(flight.fullCardVisible()).toBe(false);

      if (change === "rebuilt") {
        // Keep the old node laid out for this frame, but make the new one
        // the live permanent. Grow must reject it even with a usable aim.
        const replacement = tile.cloneNode(true) as HTMLElement;
        Object.defineProperty(replacement, "offsetWidth", { value: TO.w });
        tile.before(replacement);
      } else if (change === "folded") {
        unmount();
      } else if (change === "reshaped") {
        tile.style.width = `${TO.w * 1.5}px`;
      } else if (change === "covered") {
        seat.dataset.seatHeld = "";
      } else {
        tile.dataset.swingOriginal = "";
      }

      flight.frame(end);
      expect(picture.isConnected).toBe(false);
      expect(flight.fullCardVisible()).toBe(true);
      expect(complete).not.toHaveBeenCalled();

      flight.frame(end + 16);
      expect(complete).toHaveBeenCalledTimes(1);
    } finally {
      flight.dispose();
    }
  });

  it.each(["Classic", "WebGL"])("%s lands the flying card when the same tile is refit", async (renderer) => {
    const takeoff = 16;
    const end = takeoff + BOARD_LAND_MS + BOARD_LAND_PRESS_MS;
    for (const phase of ["resting", "travelling", "pressed"] as const) {
      const { tile, unmount } = mountTile();
      tile.style.visibility = "hidden";
      let aim = TO;
      const complete = vi.fn(() => { tile.style.visibility = ""; });
      const flight = renderer === "Classic" ? mountClassicFlight(complete, () => aim) : mountWebGlFlight(tile, complete, () => aim);

      try {
        flight.frame(0);
        await settle();
        const picture = document.querySelector("[data-grow-tile]");
        expect(picture).toBeInTheDocument();
        if (phase !== "resting") {
          flight.frame(takeoff);
          if (phase === "pressed") flight.frame(end - 1);
          expect(picture).toBeVisible();
          expect(flight.fullCardVisible()).toBe(false);
        }

        // Simulate an ancestor-driven refit: the layout box shrinks without
        // changing the tile's aspect or observed markup.
        aim = { ...TO, w: TO.w * 0.9, h: TO.h * 0.9 };
        Object.defineProperty(tile, "offsetWidth", { value: aim.w });
        Object.defineProperty(tile, "offsetHeight", { value: aim.h });

        flight.frame(phase === "resting" ? takeoff : phase === "travelling" ? takeoff + BOARD_LAND_MS / 2 : end);
        expect(picture?.isConnected, phase).toBe(false);
        expect(flight.fullCardVisible(), phase).toBe(true);
        expect(tile.style.visibility, phase).toBe("hidden");
        expect(complete, phase).not.toHaveBeenCalled();

        flight.frame(phase === "pressed" ? end + 16 : end);
        expect(complete, phase).toHaveBeenCalledTimes(1);
        expect(tile.style.visibility, phase).toBe("");
      } finally {
        flight.dispose();
        unmount();
      }
    }
  });

  it.each(["Classic", "WebGL"])("%s uses one final aim for a zoomed, moved tile on the same node", async (renderer) => {
    const { tile } = mountTile();
    tile.style.visibility = "hidden";
    const box = vi.fn(() => new DOMRect(450, 360, TO.w, TO.h));
    tile.getBoundingClientRect = box;
    const complete = vi.fn();
    const aim = () => viewportCardPose(tile);
    const flight = renderer === "Classic" ? mountClassicFlight(complete, aim) : mountWebGlFlight(tile, complete, aim);
    const takeoff = 16;
    const end = takeoff + BOARD_LAND_MS + BOARD_LAND_PRESS_MS;

    try {
      flight.frame(0);
      await settle();
      flight.frame(takeoff);
      const seat = tile.parentElement!;
      seat.dataset.seatHeld = "";
      flight.frame(end - 1);
      const picture = paintedGrowPicture();
      delete seat.dataset.seatHeld;
      const next = new DOMRect(460, 365, TO.w * 0.9, TO.h * 0.9);
      seat.style.zoom = "0.9";
      box.mockClear().mockReturnValue(next);

      // Production keeps the veil through layout projection. The fixture's
      // inline visibility can be reset by the mounted card's motion styles.
      tile.style.visibility = "hidden";
      expect(getComputedStyle(tile).visibility).toBe("hidden");
      flight.frame(end);
      expect(complete).toHaveBeenCalledTimes(1);
      expect(picture.isConnected).toBe(true);
      expect(picture.style.transform).toBe(`translate(${next.x + next.width / 2}px, ${next.y + next.height / 2}px)`);
      expect((picture.lastElementChild as HTMLElement).style.transform).toContain("scale(0.9)");
      tile.style.visibility = "";
      await settle();
      expect(picture.isConnected).toBe(false);
      expect(box).toHaveBeenCalledTimes(1);
    } finally {
      flight.dispose();
    }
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
      expect(flight.fullCardVisible()).not.toBe(true);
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
