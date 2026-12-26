import { act, cleanup, render } from "@testing-library/react";
import { Scene, Texture } from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { PrintingEntry } from "../../../../services/scryfall.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../../stores/preferencesStore.ts";
import { PermanentCard } from "../../../board/PermanentCard.tsx";
import { buildGameObject, buildObjectMap } from "../../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../../test/factories/gameStateFactory.ts";
import { GrowDeparture } from "../../../../animation/growDeparture.ts";
import { GROW_READY_MAX_MS } from "../../../../animation/growMotion.ts";
import type { BoardArcRequest } from "../../../../animation/presenters/types.ts";
import { CastArcAnimation } from "../../CastArcAnimation.tsx";
import { createCardFlight, restingState } from "../cardFlight.ts";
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
  useCardImage: (_name: string, options?: { size?: string }) => ({
    src: options?.size === "normal" ? NORMAL_URL : ART_CROP_URL,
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
const originalDecode = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, "decode");
let frames: FrameRequestCallback[] = [];

function flushAnimationFrame(now = 0): void {
  const pending = frames;
  frames = [];
  for (const callback of pending) callback(now);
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
  Object.defineProperty(HTMLImageElement.prototype, "decode", {
    configurable: true,
    writable: true,
    value: () => Promise.resolve(),
  });
  vi.spyOn(HTMLImageElement.prototype, "complete", "get").mockReturnValue(true);
  vi.spyOn(HTMLImageElement.prototype, "naturalWidth", "get").mockReturnValue(1000);
  const getRect = Element.prototype.getBoundingClientRect;
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    if (this.matches("img.object-cover")) return new DOMRect(5, 16, 90, 59);
    return getRect.call(this);
  });
  placeCards([X]);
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

function placeCards(ids: number[]) {
  const objects = ids.map((id) => buildGameObject({
    id,
    zone: "Battlefield",
    name: "Llanowar Elves",
    power: 1,
    base_power: 1,
    toughness: 1,
    base_toughness: 1,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Druid"] },
    mana_cost: { type: "Cost", shards: ["Green"], generic: 0 },
    printed_ref: { oracle_id: ORACLE, face_name: "Llanowar Elves" },
  }));
  useGameStore.setState({
    gameState: buildGameState({ objects: buildObjectMap(...objects), battlefield: ids }),
  });
}

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  if (originalDecode) Object.defineProperty(HTMLImageElement.prototype, "decode", originalDecode);
  else Reflect.deleteProperty(HTMLImageElement.prototype, "decode");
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
    await settle();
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

const LEAVE_AT = 240;
const FROM = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
const TO = { x: 360, y: 445, w: 100, h: 80, angleDeg: 0 };

function mountedLanding(renderer: "Classic" | "WebGL", count: number) {
  const ids = Array.from({ length: count }, (_, i) => X + i);
  placeCards(ids);
  const battlefield = (key: number) => <>{ids.map((id) => <PermanentCard key={`${key}-${id}`} objectId={id} />)}</>;
  const view = render(battlefield(0));
  const tiles = () => ids.map((id) => {
    const tile = view.container.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`);
    if (!tile) throw new Error(`Missing permanent ${id}`);
    return tile;
  });
  const veil = () => {
    for (const tile of tiles()) {
      tile.style.width = "100px";
      tile.style.height = "80px";
      tile.style.visibility = "hidden";
      tile.classList.add("invisible");
      Object.defineProperty(tile, "offsetWidth", { configurable: true, value: 100 });
    }
  };
  veil();
  const departure = new GrowDeparture(LEAVE_AT);
  const controllers = ids.map(() => new AbortController());
  const timings = ids.map(() => ({ leaveAtMs: LEAVE_AT }));
  const members = controllers.map(({ signal }) => departure.join(signal));
  const webgl: ReturnType<typeof createCardFlight>[] = [];
  const back = new Texture();
  const placeholder = new Texture();
  const host = { scene: new Scene(), backTexture: back, placeholderTexture: placeholder, canvasOrigin: () => new DOMRect() };
  if (renderer === "Classic") {
    render(<>{ids.map((id, i) => {
      const board: BoardArcRequest = {
        objectId: id, ownerId: 0, snapshotSeq: 1, from: FROM, aim: () => TO,
        accepts: () => true, stillThere: () => true, endFace: null,
        timing: timings[i], signal: controllers[i].signal, growMember: members[i],
      };
      return <CastArcAnimation key={id} board={board} mode="resolve-permanent" onComplete={() => {}}
        snapshot={{ objectId: id, cardName: "Llanowar Elves", faceIndex: 0, isToken: false }} />;
    })}</>);
  } else {
    ids.forEach((id, i) => {
      const face = document.createElement("img");
      face.src = NORMAL_URL;
      webgl.push(createCardFlight(host, {
        objectId: id, route: { from: "Stack", to: "Battlefield", ownerId: 0 },
        from: restingState(FROM, "none"), front: new Texture(face), back, flip: "none", pace: 1,
        delayMs: 0, wash: null, rest: null, tier: "reduced", committed: () => true,
        aim: () => ({ kind: "own", el: tiles()[i], pose: TO, opacity: 1, faceImagesSettled: true }),
        board: { mode: "resolve-permanent", timing: timings[i], growMember: members[i],
          signal: controllers[i].signal, complete: () => {} },
        onRelease: () => {},
      }));
    });
  }
  const onFallback = vi.fn((event: Event) => event instanceof CustomEvent ? event.detail : null);
  document.addEventListener("grow-fallback", onFallback);
  return {
    tiles, onFallback,
    roots: () => ids.map((id) => document.querySelector<HTMLElement>(`[data-grow-tile="${id}"]`)),
    remount() { view.rerender(battlefield(1)); veil(); },
    async frame(now: number) {
      await act(async () => {
        flushAnimationFrame(now);
        for (const flight of webgl) flight.update(now);
        await settle();
      });
    },
    dispose() {
      document.removeEventListener("grow-fallback", onFallback);
      for (const controller of controllers) controller.abort();
      for (const flight of webgl) flight.dispose(true);
      back.dispose();
      placeholder.dispose();
    },
  };
}

describe.each(["Classic", "WebGL"] as const)("%s departures over real permanent cards", (renderer) => {
  it.each([1, 2, 4])("prepaints all %i landings and keeps the copies across equivalent resting writes", async (count) => {
    const landing = mountedLanding(renderer, count);
    try {
      for (let now = 16; now <= 144; now += 16) await landing.frame(now);
      const prepared = landing.roots();
      const restingRadius = renderer === "Classic" ? 8 : FROM.w * 0.046;
      for (const root of prepared) {
        expect(root?.style.opacity).toBe("1");
        expect(root?.style.clipPath).toBe(`inset(-44px -31.5px round ${restingRadius}px)`);
        expect(root?.querySelector<HTMLImageElement>("img")?.naturalWidth).toBeGreaterThan(0);
      }
      const restingTransforms = prepared.map((root) => root?.style.transform);

      for (const now of [160, 176]) {
        for (const tile of landing.tiles()) {
          tile.classList.toggle("invisible");
          tile.style.transform = `rotate(${now}deg)`;
          tile.dataset.tapAngle = String(now);
          const label = tile.querySelector('[data-card-label="name"]');
          if (!label) throw new Error("Missing card name");
          label.setAttribute("class", label.getAttribute("class") ?? "");
          label.textContent = label.textContent;
          if (label instanceof HTMLElement) label.style.setProperty("--card-foil-time", String(now));
        }
        await landing.frame(now);
        landing.roots().forEach((root, i) => expect(root).toBe(prepared[i]));
      }
      landing.remount();
      await landing.frame(192);
      const tiles = landing.tiles();
      const boardWrites: MutationRecord[] = [];
      const observeBoard = new MutationObserver((records) => boardWrites.push(...records));
      for (const tile of tiles) observeBoard.observe(tile, { subtree: true, attributeFilter: ["style"] });
      try {
        await landing.frame(LEAVE_AT);
        expect([...boardWrites, ...observeBoard.takeRecords()]).toEqual([]);
      } finally {
        observeBoard.disconnect();
      }
      await landing.frame(LEAVE_AT + 48);
      landing.roots().forEach((root, i) => {
        expect(root).toBe(prepared[i]);
        expect(root?.style.transform).not.toBe(restingTransforms[i]);
        expect(root?.style.opacity).toBe("1");
        expect(root?.style.clipPath).toBe("");
      });
      expect(landing.onFallback).not.toHaveBeenCalled();
    } finally {
      landing.dispose();
    }
  });

  it.each(["art-changed", "decode-pending"] as const)("reports %s for a refused landing", async (reason) => {
    let releaseDecode: (() => void) | undefined;
    if (reason === "decode-pending") {
      const gate = new Promise<void>((resolve) => { releaseDecode = resolve; });
      vi.spyOn(HTMLImageElement.prototype, "decode").mockReturnValue(gate);
    }
    const landing = mountedLanding(renderer, 1);
    try {
      for (let now = 16; now <= 144; now += 16) await landing.frame(now);
      if (reason === "art-changed") {
        const art = landing.tiles()[0].querySelector<HTMLImageElement>("img.object-cover");
        if (!art) throw new Error("Missing crop art");
        art.src = ART_CROP_URL.replace(PRINT_ID, "another-printing");
      }
      await landing.frame(LEAVE_AT);
      await landing.frame(LEAVE_AT + GROW_READY_MAX_MS);
      expect(landing.roots()).toEqual([null]);
      expect(landing.onFallback).toHaveBeenCalledTimes(1);
      expect(landing.onFallback.mock.results[0]?.value).toEqual({
        objectId: X,
        blocker: { objectId: X, reason, ...(reason === "decode-pending" && { timedOut: true }) },
      });
    } finally {
      landing.dispose();
      releaseDecode?.();
      await settle();
    }
  });
});
