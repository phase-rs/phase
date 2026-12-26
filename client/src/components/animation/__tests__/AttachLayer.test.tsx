import { readFileSync } from "node:fs";
import type { ReactElement } from "react";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { motion } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CardType, GameEvent, GameObject, GameState, ManaCost, ObjectId, Zone } from "../../../adapter/types.ts";
import { BOARD_LAND_MS, BOARD_LAND_PRESS_MS } from "../../../animation/boardMotion.ts";
import { clearCardLandings, rememberCardLanding, takeCardLanding } from "../../../animation/cardLanding.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { markPictured } from "../../board/seatActivation.ts";
import { ArtCropCard } from "../../card/ArtCropCard.tsx";
import { AttachLayer } from "../AttachLayer.tsx";
import { CardTurnLayer } from "../CardTurnLayer.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "/back.png", isLoading: false }),
  useCardImage: vi.fn((name: string) => ({
    src: name ? `/${name}.png` : null,
    isLoading: false,
    advanceFailedSource: () => {},
  })),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
}));

const BEARS = 1;
const CARD = 2;
const GIANT = 3;
const SECOND = 4;
const STRENGTH = "Holy Strength";
const PRODUCTION = "Mechanized Production";
const SPLITTER = "Bonesplitter";
const HEIRLOOM = "Neglected Heirloom";
const BLADE = "Ashmouth Blade";

/** jsdom lays nothing out: an element titled `box:left,top,width,height` stands there. */
const boxOf = (element: Element) =>
  element.getAttribute("title")?.match(/^box:(.*)$/)?.[1].split(",").map(Number);
const HOST_BOXES: Record<ObjectId, number[]> = { [BEARS]: [100, 300, 120, 90], [GIANT]: [300, 300, 120, 90] };
/** Smaller than the creatures, as a row of artifacts can be. */
const LOOSE_BOX = [600, 500, 60, 45];
/** The viewer's library pile, on screen. */
const LIBRARY_BOX = [700, 100, 100, 140];
/** An attached tile shows 22px past its host's right edge. */
const boxFor = (object: GameObject, objects: GameState["objects"]): number[] => {
  const parent = object.attached_to?.type === "Object" ? objects[object.attached_to.data] : undefined;
  const host = parent && boxFor(parent, objects);
  if (!host) return HOST_BOXES[object.id] ?? LOOSE_BOX;
  // Among full cards main squeezes an attached one to a line past its host's right edge.
  if (usePreferencesStore.getState().battlefieldCardDisplay === "full_card") {
    return [host[0] + host[2] + 20, host[1], 2, host[3]];
  }
  return [host[0] + 22, ...host.slice(1)];
};

interface Played {
  element: HTMLElement;
  keyframes: Keyframe[];
  duration: number;
  animation: { onfinish: (() => void) | null; cancel: () => void };
}
let played: Played[] = [];
let reducedMotion = false;
const motionListeners = new Set<(event: { matches: boolean }) => void>();
const originals = ["animate", "decode", "offsetWidth", "offsetHeight", "getBoundingClientRect"].map((key) => {
  const target = key === "decode" ? HTMLImageElement.prototype : HTMLElement.prototype;
  return { target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) };
});

interface Printed {
  cost: ManaCost;
  types: CardType;
  power: number | null;
  toughness: number | null;
  /** What the card gives its host while attached, as [power, toughness]. */
  bonus?: [number, number];
}

/** As printed in `card-data.json`. */
const PRINTED: Record<string, Printed> = {
  "Grizzly Bears": {
    cost: { type: "Cost", shards: ["Green"], generic: 1 },
    types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: 2, toughness: 2,
  },
  "Hill Giant": {
    cost: { type: "Cost", shards: ["Red"], generic: 3 },
    types: { supertypes: [], core_types: ["Creature"], subtypes: ["Giant"] },
    power: 3, toughness: 3,
  },
  "Holy Strength": {
    cost: { type: "Cost", shards: ["White"], generic: 0 },
    types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    power: null, toughness: null, bonus: [1, 2],
  },
  "Mechanized Production": {
    cost: { type: "Cost", shards: ["Blue", "Blue"], generic: 2 },
    types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    power: null, toughness: null,
  },
  Bonesplitter: {
    cost: { type: "Cost", shards: [], generic: 1 },
    types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    power: null, toughness: null, bonus: [2, 0],
  },
  "Vulshok Morningstar": {
    cost: { type: "Cost", shards: [], generic: 2 },
    types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    power: null, toughness: null, bonus: [2, 2],
  },
  "Neglected Heirloom": {
    cost: { type: "Cost", shards: [], generic: 1 },
    types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    power: null, toughness: null,
  },
  "Ashmouth Blade": {
    cost: { type: "NoCost" },
    types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    power: null, toughness: null,
  },
};

function card(id: ObjectId, name: string, extra: Partial<GameObject> = {}): GameObject {
  const printed = PRINTED[name];
  if (!printed) throw new Error(`no printed values for ${name}`);
  return buildGameObject({
    id, name, zone: "Battlefield", incarnation: 1, display_visible_to_viewer: true,
    card_types: printed.types,
    mana_cost: printed.cost,
    power: printed.power,
    toughness: printed.toughness,
    base_power: printed.power,
    base_toughness: printed.toughness,
    ...extra,
  });
}

const on = (host: ObjectId): Partial<GameObject> => ({ attached_to: { type: "Object", data: host } });

/** Bears and Giant, with `cards` beside or on them. */
function table(...cards: GameObject[]): GameState {
  const host = (id: ObjectId, name: string): GameObject => ({
    ...card(id, name),
    attachments: cards.filter(({ attached_to: to }) => to?.type === "Object" && to.data === id).map(({ id: one }) => one),
  });
  const all = [host(BEARS, "Grizzly Bears"), host(GIANT, "Hill Giant")]
    .filter(({ id }) => !cards.some((other) => other.id === id))
    .concat(cards)
    .map((object) => {
      if (object.attachments.length === 0) return object;
      let bonusPower = 0;
      let bonusToughness = 0;
      for (const id of object.attachments) {
        const attached = cards.find((one) => one.id === id);
        const [power, toughness] = (attached && PRINTED[attached.name]?.bonus) || [0, 0];
        bonusPower += power;
        bonusToughness += toughness;
      }
      return {
        ...object,
        power: object.base_power === null ? null : object.base_power + bonusPower,
        toughness: object.base_toughness === null ? null : object.base_toughness + bonusToughness,
      };
    });
  return buildGameState({
    objects: buildObjectMap(...all),
    battlefield: all.filter(({ zone }) => zone === "Battlefield").map(({ id }) => id),
  });
}

const attached = (host: ObjectId, id: ObjectId = CARD): GameEvent =>
  ({ type: "Attached", data: { attachment_id: id, target: { Object: host } } });
const unattached = (host: ObjectId): GameEvent =>
  ({ type: "Unattached", data: { attachment_id: CARD, old_target: { Object: host } } });
/** The engine's report of what an attachment did to a creature. */
const reading = (id: ObjectId, power: number, toughness: number): GameEvent => ({
  type: "PowerToughnessChanged",
  data: {
    object_id: id, incarnation: 1, kind: "BoundaryPresentation",
    power: 2 + power, toughness: 2 + toughness, power_delta: power, toughness_delta: toughness,
  },
});
const entered = (from: Zone): GameEvent => ({ type: "ZoneChanged", data: { object_id: CARD, from, to: "Battlefield" } });

const casting = (spell: Partial<GameObject> = {}) => table(card(CARD, STRENGTH, { zone: "Stack", ...spell }));
const enchanted = (extra: Partial<GameObject> = {}) => table(card(CARD, STRENGTH, { ...on(BEARS), ...extra }));
const RESOLVES = [entered("Stack"), attached(BEARS)];
const loose = () => table(card(CARD, SPLITTER));
const equipped = (host: ObjectId = BEARS, extra: Partial<GameObject> = {}) =>
  table(card(CARD, SPLITTER, { ...on(host), ...extra }));

interface Layout {
  hidden?: boolean;
  /** Tiles slide to a new place, as the board's do. */
  glide?: boolean;
}

/** `shown` attachments of one host have a tile; the rest are behind its "+N". */
function Board({ shown, hidden, glide }: { shown: number } & Layout) {
  const objects = useGameStore((s) => s.gameState?.objects) ?? {};
  const permanents = Object.values(objects).filter(({ zone }) => zone === "Battlefield");
  const tileFor = (object: GameObject): ReactElement => {
    const attachments = object.attachments.map((id) => objects[id]);
    return (
      <motion.div
        key={object.id}
        layoutId={glide ? `permanent-${object.id}` : undefined}
        data-permanent-card={object.id}
        data-object-id={object.id}
        data-object-incarnation={object.incarnation ?? 0}
        data-tap-angle={object.tapped ? 90 : undefined}
        className={hidden && object.id === CARD ? "invisible" : undefined}
        title={`box:${boxFor(object, objects)}`}
      >
        {attachments.slice(0, shown).map((one) => <div key={one.id} data-attach-peek="22">{tileFor(one)}</div>)}
        <div className="z-10"><ArtCropCard objectId={object.id} keepsFace /></div>
      </motion.div>
    );
  };
  return permanents.filter(({ attached_to: to }) => to === null || to === undefined).map(tileFor);
}

const tile = (id: ObjectId = CARD) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const layers = () => [...document.querySelectorAll<HTMLElement>(".card-attach-layer")];
const drawn = () => layers().filter(({ style }) => style.visibility === "visible");
/** The one copy on screen. */
const copy = () => {
  expect(drawn()).toHaveLength(1);
  return drawn()[0].querySelector<HTMLElement>(".card-attach-card")!;
};
const whole = () => document.querySelector<HTMLElement>(".card-attach-whole");
/** What a creature's own power and toughness box says. */
const box = (id: ObjectId) => [...tile(id).querySelectorAll<HTMLElement>("[data-permanent-pt]")].at(-1)?.textContent;
const numbers = () => [...document.querySelectorAll("[data-pt-float]")].map(({ textContent }) => textContent);
const halos = () => played.filter(({ keyframes }) => keyframes.some((frame) => "boxShadow" in frame)).map(({ element }) => element);
const glows = () => document.querySelectorAll<HTMLElement>(".card-attach-glow");
/** Whether a part of the attached tile shows; its card's face, unless another is named. */
const seen = (id: ObjectId = CARD, part = ":scope > .z-10") => {
  for (let element = tile(id).querySelector<HTMLElement>(part); element; element = element.parentElement) {
    if (getComputedStyle(element).opacity === "0") return false;
  }
  return true;
};
const centreOf = (card: HTMLElement) => {
  const [x, y] = /translate\((-?[\d.]+)px, (-?[\d.]+)px\)/.exec(card.style.transform)!.slice(1).map(Number);
  return [x + Number.parseFloat(card.style.width) / 2, y + Number.parseFloat(card.style.height) / 2];
};
const centre = () => centreOf(copy());
const middle = ([x, y, w, h]: number[]) => [x + w / 2, y + h / 2];
const expectCentre = ([x, y]: number[]) => {
  expect(centre()[0]).toBeCloseTo(x, 0);
  expect(centre()[1]).toBeCloseTo(y, 0);
};
const clips = (layer: HTMLElement) => layer.style.clipPath;

async function pass(ms: number) {
  await act(() => vi.advanceTimersByTimeAsync(ms));
}

async function loadImages(root: ParentNode = document) {
  await act(async () => {
    for (const image of root.querySelectorAll("img")) fireEvent.load(image);
  });
}

function commit(gameState: GameState, events: GameEvent[] = [], eventsPresented = true) {
  act(() => { useGameStore.setState({ gameState, events, eventsPresented }); });
}

async function board(before: GameState, shown = 1, layout: Layout = {}, attachFirst = false) {
  act(() => { useGameStore.setState({ gameState: before, events: [], eventsPresented: false }); });
  const view = render(
    <>
      <div data-flex-zone="battlefield"><Board shown={shown} {...layout} /></div>
      {attachFirst ? <><AttachLayer /><CardTurnLayer /></> : <><CardTurnLayer /><AttachLayer /></>}
    </>,
  );
  await loadImages();
  return view;
}

function holdSeat(boxes: Partial<Record<ObjectId, number[]>>, trialHeight = 700) {
  const content = document.querySelector<HTMLElement>('[data-flex-zone="battlefield"]')!;
  content.setAttribute("data-seat-rows-scroller", "");
  content.title = `box:0,0,900,${trialHeight}`;
  Object.defineProperty(content, "offsetWidth", { value: 0 });
  const copy = content.cloneNode(true) as HTMLElement;
  copy.title = "box:0,0,900,700";
  Object.defineProperty(copy, "offsetWidth", { value: 0 });
  const copies = copy.querySelectorAll<HTMLElement>("*");
  const picture = document.createElement("div");
  picture.setAttribute("data-seat-hold", "");
  markPictured(copy, content);
  content.querySelectorAll<HTMLElement>("*").forEach((live, index) => {
    const shown = copies[index];
    markPictured(shown, live);
    const box = boxes[Number(live.dataset.permanentCard)];
    if (box) shown.title = `box:${box}`;
    for (const { name } of Array.from(shown.attributes)) {
      if (name.startsWith("data-") && name !== "data-tap-angle") shown.removeAttribute(name);
    }
  });
  copy.removeAttribute("data-seat-rows-scroller");
  copy.removeAttribute("data-flex-zone");
  content.setAttribute("data-seat-held", "");
  picture.append(copy);
  content.after(picture);
  return () => {
    picture.remove();
    content.removeAttribute("data-seat-held");
  };
}

/** The Aura has resolved from the stack at 800,100 and every picture is there. */
async function enchant() {
  const view = await board(casting());
  stackEntry();
  commit(enchanted(), RESOLVES);
  await loadImages();
  await pass(16);
  return view;
}

/** The Equipment is on its way from its own tile. */
async function equip() {
  const view = await board(loose());
  commit(equipped(), [attached(BEARS)]);
  await loadImages();
  await pass(16);
  return view;
}

function stackEntry(box = "box:800,100,100,140") {
  const element = document.createElement("div");
  element.setAttribute("data-stack-entry", String(CARD));
  element.title = box;
  document.body.append(element);
}

function libraryPile() {
  const element = document.createElement("div");
  element.setAttribute("data-library-pile", "0");
  element.title = `box:${LIBRARY_BOX}`;
  document.body.append(element);
}

function finishGlow() {
  act(() => { for (const { animation } of played) animation.onfinish?.(); });
}

function expectAtRest() {
  expect(layers()).toHaveLength(0);
  expect(glows()).toHaveLength(0);
  expect(document.querySelectorAll(`[data-attach-arriving], [data-permanent-card="${BEARS}"][data-tile-held]`)).toHaveLength(0);
  expect(flightVeilCovers(useAnimationStore.getState(), CARD, "Stack")).toBe(false);
  expect(useAnimationStore.getState().heldPT.size).toBe(0);
  expect(numbers()).toEqual([]);
}

let hidingRule: HTMLStyleElement;

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  useGameStore.getState().reset();
  useGameStore.setState({ lastCommittedSeq: 0, pendingUndoId: null });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, battlefieldCardDisplay: "art_crop" });
  vi.mocked(useCardImage).mockClear();
  played = [];
  reducedMotion = false;
  motionListeners.clear();
  // As `index.css` hides the arriving tile.
  const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8");
  hidingRule = document.createElement("style");
  hidingRule.textContent = /^\[data-attach-arriving\][^{}]*\{\s*opacity: 0 !important;\s*\}/m.exec(css)![0];
  document.head.append(hidingRule);
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
    media: query,
    get matches() { return reducedMotion; },
    onchange: null,
    addEventListener: (_type: string, listener: (event: { matches: boolean }) => void) => {
      motionListeners.add(listener);
    },
    removeEventListener: (_type: string, listener: (event: { matches: boolean }) => void) => {
      motionListeners.delete(listener);
    },
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  }) as unknown as MediaQueryList);
  Object.defineProperties(HTMLElement.prototype, {
    animate: {
      configurable: true,
      value(this: HTMLElement, keyframes: Keyframe[], options: KeyframeAnimationOptions) {
        const animation = { onfinish: null, cancel: () => {} };
        played.push({ element: this, keyframes, duration: Number(options.duration), animation });
        return animation;
      },
    },
    offsetWidth: { configurable: true, get(this: HTMLElement) { return boxOf(this)?.[2] ?? 0; } },
    offsetHeight: { configurable: true, get(this: HTMLElement) { return boxOf(this)?.[3] ?? 0; } },
    getBoundingClientRect: {
      configurable: true,
      value(this: HTMLElement) {
        const [x = 0, y = 0, w = 0, h = 0] = boxOf(this) ?? [];
        return new DOMRect(x, y, w, h);
      },
    },
  });
  Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: () => Promise.resolve() });
});

afterEach(() => {
  cleanup();
  clearCardLandings();
  useGameStore.getState().reset();
  for (const { target, key, descriptor } of originals) {
    if (descriptor) Object.defineProperty(target, key, descriptor);
    else Reflect.deleteProperty(target, key);
  }
  Reflect.deleteProperty(document, "visibilityState");
  hidingRule.remove();
  document.querySelectorAll("[data-stack-entry]").forEach((element) => element.remove());
  document.querySelectorAll("[data-library-pile]").forEach((element) => element.remove());
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const stopMotion: Array<[string, () => void]> = [
  ["a hidden tab", () => {
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
    document.dispatchEvent(new Event("visibilitychange"));
  }],
  ["speed zero", () => usePreferencesStore.setState({ animationSpeedMultiplier: 0 })],
  ["reduced motion", () => {
    reducedMotion = true;
    for (const listener of [...motionListeners]) listener({ matches: true });
  }],
];
const interruptions: Array<[string, () => void]> = [
  ["a takeback", () => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 })],
  ["a pending undo", () => useGameStore.setState({ pendingUndoId: 1 })],
  ["a new game", () => useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 })],
  ["the Equipment leaving", () => useGameStore.setState({ gameState: table() })],
  ["the Equipment coming off", () => useGameStore.setState({ gameState: loose() })],
  ["its host leaving", () => useGameStore.setState({
    gameState: table(card(BEARS, "Grizzly Bears", { zone: "Graveyard" }), card(CARD, SPLITTER)),
  })],
  ...stopMotion,
];

describe("AttachLayer", () => {
  it("brings an Aura from the stack as the whole card, once", async () => {
    await board(casting());
    stackEntry("box:770,58,160,224");
    const arrive = vi.fn();
    rememberCardLanding(CARD, 1, useGameStore.getState().gameSessionGeneration, 1, arrive);
    commit(enchanted(), RESOLVES);
    await loadImages();
    await pass(16);

    expectCentre([850, 170]);
    expect(copy().style.width).toBe("160px");
    expect(copy().style.transform).toContain("scale(1)");
    const content = copy().querySelector<HTMLElement>(".card-attach-content")!;
    const pictureScale = Number(content.style.scale);
    expect(Number.parseFloat(content.style.width) * pictureScale).toBeCloseTo(160);
    expect(Number.parseFloat(content.style.height) * pictureScale).toBeCloseTo(120);
    expect(whole()!.querySelector("img")).toHaveAttribute("src", `/${STRENGTH}.png`);
    expect(whole()!.style.opacity).toBe("1");
    // Neither the spell on the stack nor the board's own arrival shows it a second time.
    expect(flightVeilCovers(useAnimationStore.getState(), CARD, "Stack")).toBe(true);
    takeCardLanding(CARD, 1, useGameStore.getState().gameSessionGeneration, 1, tile());
    expect(arrive).not.toHaveBeenCalled();

    await pass(500);
    expect(copy().style.width).toBe("160px");
  });

  it("keeps the whole card up until the tile's picture has decoded", async () => {
    await board(casting());
    stackEntry();
    commit(enchanted(), RESOLVES);
    await loadImages(whole()!);
    await pass(900);

    expect(whole()!.style.opacity).toBe("1");
    expect(seen()).toBe(false);

    await loadImages(tile());
    await pass(200);
    expect(whole()!.style.opacity).toBe("0");
    expect(copy().querySelector(".card-attach-face")).not.toBeNull();
  });

  it("hands off from the opaque stack card to the art tile on the board landing clock", async () => {
    await enchant();
    const handoff = BOARD_LAND_MS + BOARD_LAND_PRESS_MS;
    for (let elapsed = 0; elapsed < handoff; elapsed += 16) {
      const card = copy();
      expect(card.style.opacity).toBe("1");
      expect(card.querySelector<HTMLElement>(".card-attach-whole")?.style.opacity).toBe("1");
      expect(card.querySelector<HTMLElement>(".card-attach-face")?.style.opacity).toBe("0");
      await pass(16);
    }
    expect(copy().style.opacity).toBe("1");
    expect(copy().querySelector<HTMLElement>(".card-attach-whole")?.style.opacity).toBe("0");
    expect(copy().querySelector<HTMLElement>(".card-attach-face")?.style.opacity).toBe("1");
  });

  it("flies above Hill Giant on the body flight layer and cuts both hands", async () => {
    const view = await board(casting());
    const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8");
    hidingRule.textContent += /\.card-attach-layer\s*\{[^}]*\}/.exec(css)![0];
    const opponentHand = document.createElement("div");
    opponentHand.setAttribute("data-opponent-hand-card", "99");
    opponentHand.title = "box:330,230,100,80";
    const ownHand = document.createElement("div");
    ownHand.setAttribute("data-hand-card", "");
    ownHand.title = "box:255,355,70,100";
    view.container.append(opponentHand, ownHand);
    stackEntry("box:310,275,100,140");
    commit(enchanted(), RESOLVES);
    await loadImages();
    await pass(16);

    const layer = drawn()[0];
    expect(layer.parentElement).toBe(document.body);
    expect(getComputedStyle(layer).zIndex).toBe("46");
    expect(Number(getComputedStyle(layer).zIndex)).toBeLessThan(GAME_Z.modal);
    expect(clips(layer)).toContain("M 334.7 230");
    expect(clips(layer)).toContain("M 258.29 355");
    expect(clips(layer)).not.toContain("M 306 300");

    opponentHand.remove();
    ownHand.remove();
    await pass(192);
    expect(drawn()).toEqual([layer]);
    expect(clips(layer)).toBe("");
    expect(seen()).toBe(false);

    // Both hands cross the sink copies and extend past the host's right edge.
    opponentHand.title = "box:178,250,50,80";
    ownHand.title = "box:178,355,50,100";
    view.container.append(opponentHand, ownHand);
    await pass(512);
    expect(drawn()).toContain(layer);
    expect(getComputedStyle(layer).zIndex).toBe("46");
    expect(clips(layer)).toContain("M 106 300");
    expect(drawn()).toHaveLength(2);
    for (const sink of drawn()) {
      // The behind copy cuts the host first, splitting the overlapping hand paths.
      // The opponent's top and our bottom edges still appear in both clips.
      expect(clips(sink)).toContain(" 225.65 250 ");
      expect(clips(sink)).toContain(" 225.65 455 ");
    }
    expect(seen()).toBe(false);

    await pass(128);
    expect(layers()).toHaveLength(0);
    expect(seen()).toBe(true);
  });

  it("cuts only the visible part of a split-seat opponent hand card", async () => {
    const view = await board(casting());
    const strip = document.createElement("div");
    strip.setAttribute("data-opponent-hand-clip", "1");
    strip.title = "box:340,250,70,40";
    const opponentHand = document.createElement("div");
    opponentHand.setAttribute("data-opponent-hand-card", "99");
    opponentHand.title = "box:330,230,100,80";
    strip.append(opponentHand);
    view.container.append(strip);
    stackEntry("box:310,275,100,140");
    commit(enchanted(), RESOLVES);
    await loadImages();
    await pass(16);

    const clip = clips(drawn()[0]);
    expect(clip).toContain("M 340 250 L 410 250");
    expect(clip).toContain("L 340 290");
    expect(clip).not.toContain("M 334.7 230");
  });

  it("starts an Equipment at its own tile, in its tile's look", async () => {
    await equip();

    expectCentre(middle(LOOSE_BOX));
    expect(whole()).toBeNull();
    expect(copy().textContent).toContain(SPLITTER);
    // Laid out for the size it will have, not blown up from the one it had.
    expect(copy().style.width).toBe("120px");
    expect(copy().style.transform).toContain("scale(0.5)");
    expect(copy().querySelectorAll(".card-attach-face")).toHaveLength(1);
  });

  it("takes off from the pictured tile when the trial layout clips the live tile", async () => {
    await board(loose());
    const start = [520, 430, 80, 60];
    const host = [220, 180, 90, 68];
    holdSeat({ [CARD]: start, [BEARS]: host }, 450);
    commit(equipped(), [attached(BEARS)]);
    await loadImages();
    await pass(16);

    expectCentre(middle(start));
    const flight = copy();
    const scale = Number(/scale\(([^)]+)\)/.exec(flight.style.transform)![1]);
    expect(parseFloat(flight.style.width) * scale).toBeCloseTo(start[2]);

    await pass(272);
    expect(clips(drawn()[0])).toContain("M 226 180");
    expect(clips(drawn()[0])).not.toContain("M 106 300");
    await pass(240);
    expectCentre(middle(host));
  });

  it("holds the landing while the picture lacks the tile on its new host", async () => {
    await board(loose());
    const host = [220, 180, 90, 68];
    const uncover = holdSeat({ [BEARS]: host });
    commit(equipped(), [attached(BEARS)]);
    await loadImages();
    await pass(1600);

    // The picture contains the Equipment at its old spot, but has no tile there
    // to take over from the flight on the creature.
    const front = drawn().at(-1)?.querySelector<HTMLElement>(".card-attach-card");
    expect(front).toBeDefined();
    expect(front!.style.opacity).toBe("1");
    expect(centreOf(front!)).toEqual(middle(host));
    expect(tile().closest("[data-attach-peek]")).toHaveAttribute("data-attach-arriving");
    expect(seen()).toBe(false);
    expect(glows()).toHaveLength(0);

    uncover();
    await pass(240);
    expect(layers()).toHaveLength(0);
    expect(seen()).toBe(true);
    expect(tile(BEARS).contains(glows()[0])).toBe(true);
  });

  it("moves an attachment from its old host to the new one", async () => {
    await board(equipped(GIANT));
    commit(equipped(BEARS), [unattached(GIANT), attached(BEARS)]);
    await loadImages();
    await pass(16);

    const [x, ...rest] = HOST_BOXES[GIANT];
    expectCentre(middle([x + 22, ...rest]));
    await pass(1000);
    expect(tile(BEARS).contains(glows()[0])).toBe(true);
  });

  it("flies above the outer tile and shows an Aura in front of its immediate host", async () => {
    const equipment = card(SECOND, SPLITTER, on(BEARS));
    await board(table(equipment, card(CARD, PRODUCTION, { zone: "Stack" })));
    stackEntry();
    commit(table(
      { ...equipment, attachments: [CARD] },
      card(CARD, PRODUCTION, on(SECOND)),
    ), [entered("Stack"), attached(SECOND)]);
    await loadImages();
    await pass(16);
    expect(clips(drawn()[0])).toBe("");

    await pass(500);
    const { left, top, width, height } = tile(SECOND).getBoundingClientRect();
    expectCentre([left + width / 2, top + height / 2]);
  });

  it("leaves the real tile in its place on each new host", async () => {
    // framer-motion took the page's own clock before the test replaced it.
    vi.useRealTimers();
    await board(loose(), 1, { glide: true });

    for (const [events, host] of [[[attached(BEARS)], BEARS], [[unattached(BEARS), attached(GIANT)], GIANT]] as const) {
      commit(equipped(host), [...events]);
      await loadImages();
      await vi.waitFor(() => expect(drawn()).toHaveLength(1), { timeout: 4000 });
      expect(["", "none"]).toContain(tile().style.transform);
      await vi.waitFor(() => expect(tile(host).querySelector(".card-attach-glow")).not.toBeNull(), { timeout: 4000 });
      finishGlow();
      expect(["", "none"]).toContain(tile().style.transform);
    }
  });

  it("shows itself in front of its host, sinks behind it, and only then is the real tile seen", async () => {
    await equip();
    // The host's corner starts a hole in what must pass behind it.
    const hostHole = "M 106 300";
    expect(clips(drawn()[0])).toContain(hostHole);

    await pass(260);
    // Nor does it cover the host's neighbour on its way past.
    expect(clips(drawn()[0])).toContain("M 306 300");

    await pass(240);
    expectCentre(middle(HOST_BOXES[BEARS]));
    expect(clips(drawn()[0])).not.toContain(hostHole);
    expect(copy().style.transform).toContain("scale(0.82)");

    await pass(200);
    expect(drawn()).toHaveLength(2);
    expect(drawn().map(clips).filter((clip) => clip.includes(hostHole))).toHaveLength(1);
    expect(seen()).toBe(false);

    await pass(200);
    expect(layers()).toHaveLength(0);
    expect(seen()).toBe(true);
    expect(glows()).toHaveLength(1);
    expect(played.map(({ element }) => element)).not.toContain(tile(BEARS));
    // The host's parts grow a little: its row must not make room for that.
    expect(tile(BEARS)).toHaveAttribute("data-tile-held");
    const nudge = played.find(({ element, keyframes, duration }) =>
      element.parentElement === tile(BEARS)
      && keyframes.map((frame) => frame["scale"]).join() === "1,1.04,1"
      && duration === 260);
    expect(nudge).toBeDefined();

    finishGlow();
    expectAtRest();
  });

  it("sinks to its own place behind its host", async () => {
    await equip();
    await pass(800);

    const behind = drawn().find((layer) => clips(layer).includes("M 106 300"));
    expect(behind).toBeDefined();
    const [x, y] = centreOf(behind!.querySelector<HTMLElement>(".card-attach-card")!);
    expect(x).toBeCloseTo(182, 0);
    expect(y).toBeCloseTo(345, 0);
  });

  it("does not land before the real tile has its picture", async () => {
    await board(loose());
    commit(equipped(), [attached(BEARS)]);
    await pass(1200);
    expect(seen()).toBe(false);

    await loadImages(tile());
    await pass(32);
    expect(seen()).toBe(true);
  });

  it("rises at its host when the spell's picture never comes", async () => {
    await board(casting());
    stackEntry();
    commit(enchanted(), RESOLVES);
    await loadImages(tile());
    await pass(1400);
    expect(drawn()).toHaveLength(0);

    // The first frame at the deadline: the whole is gone and the card rises from below its host.
    await pass(104);
    expect(whole()).toBeNull();
    expectCentre([182, 445]);
    expect(copy().style.opacity).toBe("0");
    await pass(16);
    expect(copy().querySelector<HTMLElement>(".card-attach-face")?.style.opacity).toBe("1");
  });

  it("lands at the deadline without the tile's picture", async () => {
    await board(loose());
    commit(equipped(), [attached(BEARS)]);
    await pass(1200);
    expect(seen()).toBe(false);

    await pass(400);
    expect(seen()).toBe(true);
    expect(glows()).toHaveLength(1);
  });

  it("stands at a tapped host's angle", async () => {
    const tapped = card(BEARS, "Grizzly Bears", { tapped: true, attachments: [CARD] });
    await board(loose());
    commit(table(tapped, card(CARD, SPLITTER, on(BEARS))), [attached(BEARS)]);
    await loadImages();
    await pass(550);

    expect(copy().style.transform).toContain("rotate(90deg)");
  });

  it("only rises at its host when it was not on screen before", async () => {
    await board(table(card(CARD, STRENGTH, { zone: "Library", display_visible_to_viewer: false })));
    libraryPile();
    commit(enchanted(), [entered("Library"), attached(BEARS)]);
    await loadImages();
    await pass(16);

    expect(whole()).toBeNull();
    expectCentre([182, 445]);
    expect(copy().style.opacity).toBe("0");
  });

  it("comes from its own place in a zone other than the stack when the viewer may see it", async () => {
    await board(table(card(CARD, STRENGTH, { zone: "Library" })));
    libraryPile();
    commit(enchanted(), [entered("Library"), attached(BEARS)]);
    expect(whole()).not.toBeNull();
    await loadImages(whole()!);
    await pass(16);

    expectCentre(middle(LIBRARY_BOX));
  });

  it.each<[string, Partial<GameObject>]>([
    ["both states face down", { face_down: true }],
    ["only the new state face down", {}],
  ])("names nothing of a face-down card (%s)", async (_name, old) => {
    await board(casting(old));
    stackEntry();
    vi.mocked(useCardImage).mockClear();
    commit(enchanted({ face_down: true }), RESOLVES);
    await loadImages(tile());
    await pass(100);

    expect(drawn()).not.toHaveLength(0);
    for (const layer of layers()) expect(layer.textContent).not.toContain(STRENGTH);
    expect(vi.mocked(useCardImage).mock.calls.map(([name]) => name)).not.toContain(STRENGTH);
  });

  it("does not draw a whole card for an old state that is face down", async () => {
    await board(casting({ face_down: true }));
    stackEntry();
    commit(enchanted(), RESOLVES);
    await loadImages(tile());
    await pass(100);

    expect(drawn()).not.toHaveLength(0);
    expect(whole()).toBeNull();
  });

  it("glows only, on the host, for a card behind the count", async () => {
    const first = card(SECOND, STRENGTH, on(BEARS));
    await board(table(first, card(CARD, SPLITTER)));
    commit(table(first, card(CARD, SPLITTER, on(BEARS))), [attached(BEARS)]);

    expect(tile()).toBeNull();
    expect(layers()).toHaveLength(0);
    expect(glows()).toHaveLength(1);
    expect(tile(BEARS).contains(glows()[0])).toBe(true);
  });

  it("glows once for two cards arriving together", async () => {
    await board(table(card(CARD, SPLITTER), card(SECOND, "Vulshok Morningstar")), 2);
    commit(
      table(card(CARD, SPLITTER, on(BEARS)), card(SECOND, "Vulshok Morningstar", on(BEARS))),
      [attached(BEARS), attached(BEARS, SECOND)],
    );
    await loadImages();
    await pass(900);

    expect(seen(CARD) && seen(SECOND)).toBe(true);
    expect(glows()).toHaveLength(1);
  });

  it("refreshes the cached sink clip when a sibling's badge lands", async () => {
    await board(table(card(CARD, STRENGTH, { zone: "Stack" }), card(SECOND, SPLITTER)), 2);
    stackEntry();
    commit(table(card(CARD, STRENGTH, on(BEARS)), card(SECOND, SPLITTER, on(BEARS))),
      [...RESOLVES, attached(BEARS, SECOND)]);
    const badge = document.createElement("div");
    badge.setAttribute("data-attachment-type-badge", "");
    badge.title = "box:230,365,12,20";
    badge.style.backgroundColor = "gold";
    tile(SECOND).parentElement!.append(badge);
    const auraLayer = whole()!.closest<HTMLElement>(".card-attach-layer")!;
    await loadImages(tile(SECOND));
    await loadImages(tile());
    // Delay the Aura's launch so it is still sinking after Bonesplitter lands.
    await pass(128);
    await loadImages(auraLayer);
    await pass(656);
    expect(seen(SECOND)).toBe(false);
    expect(clips(auraLayer)).toContain("M 106 300");
    expect(clips(auraLayer)).not.toContain("M 230 365");

    await pass(64);
    expect(seen(SECOND)).toBe(true);
    expect(seen()).toBe(false);
    expect(auraLayer.style.visibility).toBe("visible");
    expect(clips(auraLayer)).toContain("M 230 365");
  });

  it.each(interruptions)("ends at once on %s", async (_name, interrupt) => {
    await equip();
    expect(drawn()).toHaveLength(1);

    act(interrupt);

    expectAtRest();
  });

  it.each(interruptions)("ends the glow on %s", async (_name, interrupt) => {
    await equip();
    await pass(850);
    expect(glows()).toHaveLength(1);

    act(interrupt);

    expectAtRest();
  });

  it("takes a spell's card off the page on a takeback", async () => {
    await enchant();

    act(() => { useGameStore.setState({ gameState: casting() }); });

    expectAtRest();
    expect(whole()).toBeNull();
  });

  it("just shows a card that attaches again on its way", async () => {
    await equip();

    commit(equipped(GIANT), [unattached(BEARS), attached(GIANT)]);
    await pass(50);

    expectAtRest();
  });

  it("ends with the layer", async () => {
    const view = await enchant();

    view.unmount();

    expectAtRest();
  });

  it.each(stopMotion)("just shows the attachment under %s", async (_name, stop) => {
    await board(casting());
    act(stop);
    commit(enchanted(), RESOLVES);

    expectAtRest();
    expect(seen()).toBe(true);
  });

  it.each<[string, GameState, GameEvent[], boolean?]>([
    ["events that are not presented", equipped(), [attached(BEARS)], false],
    ["an attachment nothing reported", equipped(), []],
    ["an attachment that came loose", loose(), [unattached(BEARS)]],
    ["an Aura on a player", table(card(CARD, STRENGTH, { attached_to: { type: "Player", data: 1 } })), [
      { type: "Attached", data: { attachment_id: CARD, target: { Player: 1 } } },
    ]],
  ])("plays nothing for %s", async (_name, after, events, presented) => {
    await board(loose());
    commit(after, events, presented);
    await pass(50);

    expectAtRest();
  });

  it("leaves a tile alone that another effect hides", async () => {
    await board(loose(), 1, { hidden: true });
    commit(equipped(), [attached(BEARS)]);
    await pass(50);

    expectAtRest();
  });

  it.each([false, true])(
    "leaves a card that turns over in the same update to its turn (attach layer first: %s)",
    async (attachFirst) => {
      await board(table(card(CARD, HEIRLOOM)), 1, {}, attachFirst);
      commit(table(card(CARD, BLADE, on(BEARS))), [
        attached(BEARS), { type: "Transformed", data: { object_id: CARD } },
      ]);

      expectAtRest();
      expect(tile()).toHaveAttribute("data-card-turning");
    },
  );

  it("leaves a card that melded in the same update to its meld", async () => {
    await board(loose());
    commit(equipped(), [
      attached(BEARS), { type: "Melded", data: { object_id: CARD, partner_id: SECOND, controller: 0 } },
    ]);

    expectAtRest();
  });

  it("follows the user's speed", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    await equip();
    await pass(1000);
    expect(drawn()).toHaveLength(1);

    await pass(700);
    expect(seen()).toBe(true);
    expect(played.map(({ duration }) => duration)).toContain(600);
  });

  it("stays out of the way of pointers and screen readers", async () => {
    await equip();
    for (const layer of layers()) expect(layer).toHaveAttribute("aria-hidden", "true");
    expect(copy().querySelector("[inert]")).not.toBeNull();
  });

  /** A part `PermanentCard` puts on the attached tile. */
  function addPart(attribute: string, value = "") {
    const part = document.createElement("div");
    part.setAttribute(attribute, value);
    tile().append(part);
    return part;
  }

  it("shows the legal-choice outline of a card on its way, and nothing else of its tile", async () => {
    await board(loose());
    commit(equipped(), [attached(BEARS)]);
    const outline = addPart("data-live-mark");
    outline.title = "box:122,300,120,90";
    outline.style.outline = "2px solid rgb(0, 0, 0)";
    await loadImages();

    for (let passed = 0; passed < 780; passed += 60) {
      await pass(60);
      expect(seen(CARD, "[data-live-mark]")).toBe(true);
      expect(seen()).toBe(false);
    }
    // The card sinks in front of the outline: the outline cuts nothing out of it.
    expect(drawn()).toHaveLength(2);
    for (const layer of drawn()) expect(clips(layer)).not.toContain("M 122 298");
  });

  it("gives the copy the look of the tile's markers, not that they are hidden", async () => {
    await board(casting());
    stackEntry();
    commit(enchanted(), RESOLVES);
    addPart("class", "permanent-status-lane").textContent = "marker";
    await loadImages();
    await pass(200);

    const marker = copy().querySelector<HTMLElement>(".card-turn-markers > *")!;
    expect(marker.textContent).toBe("marker");
    expect(marker.style.opacity).not.toBe("0");
    expect(seen(CARD, ".permanent-status-lane")).toBe(false);
  });

  it("keeps the layers out of pointers' way", () => {
    const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8");
    const rule = (selector: string) => {
      const start = css.indexOf(selector);
      expect(start).toBeGreaterThanOrEqual(0);
      return css.slice(start, css.indexOf("}", start));
    };

    const layersRule = rule(".card-attach-layer {");
    expect(layersRule).toMatch(/position:\s*fixed/);
    expect(layersRule).toMatch(/visibility:\s*hidden/);
    expect(layersRule).toMatch(/pointer-events:\s*none/);
  });

  describe("on a board of full cards", () => {
    beforeEach(() => usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" }));

    const [HOST_W, HOST_H] = HOST_BOXES[BEARS].slice(2);
    const scale = (card: HTMLElement) => Number(/scale\((-?[\d.]+)\)/.exec(card.style.transform)![1]);
    const copies = () => drawn().map((layer) => layer.querySelector<HTMLElement>(".card-attach-card")!);

    /** Every frame's copy is a card of its host's size, with the card's own picture. */
    async function watchCopies(ms: number, picture: string) {
      let frames = 0;
      for (let passed = 0; passed < ms; passed += 16) {
        for (const card of copies()) {
          frames += 1;
          expect([card.style.width, card.style.height]).toEqual([`${HOST_W}px`, `${HOST_H}px`]);
          expect(card.querySelector(".card-attach-whole img")).toHaveAttribute("src", `/${picture}.png`);
          expect(card.querySelector<HTMLElement>(".card-attach-whole")!.style.opacity).toBe("1");
        }
        await pass(16);
      }
      return frames;
    }

    it.each([
      ["an Equipment from its own tile", loose(), equipped(), [attached(BEARS)], SPLITTER],
      ["a move from one creature to another", equipped(GIANT), equipped(), [unattached(GIANT), attached(BEARS)], SPLITTER],
      ["an Aura from the stack", casting(), enchanted(), RESOLVES, STRENGTH],
    ] as const)("keeps a whole card of the host's size for %s", async (_name, before, after, events, picture) => {
      await board(before);
      stackEntry();
      commit(after, [...events]);
      await loadImages();
      await pass(16);

      expect(await watchCopies(700, picture)).toBeGreaterThan(20);
    });

    it("shows the Aura that came from the stack even if its picture never loads", async () => {
      await board(casting());
      stackEntry();
      commit(enchanted(), RESOLVES);
      await pass(1600);

      expect(drawn()).toHaveLength(1);
      expect(copy().textContent).toContain(STRENGTH);
    });

    it("ends out of sight behind the host, then shows main's line without waiting for its picture", async () => {
      await board(loose());
      commit(equipped(), [attached(BEARS)]);
      for (const layer of layers()) await loadImages(layer);
      await pass(780);

      // Sinking: what stays behind the host lies wholly inside it.
      expect(copies()).toHaveLength(2);
      const [behind] = copies();
      expect(scale(behind)).toBeLessThan(1);
      const [x, y] = /translate\((-?[\d.]+)px, (-?[\d.]+)px\)/.exec(behind.style.transform)!.slice(1).map(Number);
      expect([x + HOST_W / 2, y + HOST_H / 2]).toEqual(middle(HOST_BOXES[BEARS]));
      expect(behind.querySelector<HTMLElement>(".card-attach-whole")!.style.boxShadow).toBe("none");
      expect(seen()).toBe(false);

      // The line's own picture never loads.
      await pass(80);
      expect(layers()).toHaveLength(0);
      expect(seen()).toBe(true);
      expect(glows()).toHaveLength(1);
    });

    it("comes out from behind the creature it was on", async () => {
      await board(equipped(GIANT));
      commit(equipped(BEARS), [unattached(GIANT), attached(BEARS)]);
      for (const layer of layers()) await loadImages(layer);
      await pass(16);

      expect(clips(drawn()[0])).toContain("M 306 300");
      const [card] = copies();
      const [x, y] = /translate\((-?[\d.]+)px, (-?[\d.]+)px\)/.exec(card.style.transform)!.slice(1).map(Number);
      expect(x + HOST_W / 2).toBeCloseTo(middle(HOST_BOXES[GIANT])[0], 0);
      expect(y + HOST_H / 2).toBeCloseTo(middle(HOST_BOXES[GIANT])[1], 0);
      expect(scale(card)).toBeCloseTo(1, 2);
    });

    it("glows only for a face-down card, whose line it cannot show as a card", async () => {
      await board(loose());
      commit(equipped(BEARS, { face_down: true }), [attached(BEARS)]);

      expect(layers()).toHaveLength(0);
      expect(glows()).toHaveLength(1);
    });

    it("ends at once when the board changes to art crops", async () => {
      await board(loose());
      commit(equipped(), [attached(BEARS)]);
      await loadImages();
      await pass(16);

      act(() => usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" }));

      expectAtRest();
    });
  });

  describe("the creature's power and toughness", () => {
    it("change, with their number and glow, when an Equipment arrives", async () => {
      await board(loose());
      commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
      await loadImages();
      await pass(816);
      expect(box(BEARS)).toBe("2/2");
      expect(numbers()).toEqual([]);
      expect(halos()).toEqual([]);
      expect(useGameStore.getState().gameState!.objects[BEARS].power).toBe(4);

      await pass(48);
      expect(glows()).toHaveLength(1);
      expect(box(BEARS)).toBe("4/2");
      expect(numbers()).toEqual(["+2/+0"]);
      expect(halos()).toEqual([tile(BEARS)]);
    });

    it("wait for an Aura that is still on the stack", async () => {
      await board(casting());
      stackEntry();
      commit(enchanted(), [...RESOLVES, reading(BEARS, 1, 2)]);
      await pass(500);
      expect(box(BEARS)).toBe("2/2");
      expect(numbers()).toEqual([]);

      await loadImages();
      await pass(900);
      expect(box(BEARS)).toBe("3/4");
      expect(numbers()).toEqual(["+1/+2"]);
    });

    it("change back on the old holder when the card lifts off, and on the new one when it arrives", async () => {
      await board(equipped(GIANT));
      commit(equipped(BEARS), [unattached(GIANT), attached(BEARS), reading(GIANT, -2, 0), reading(BEARS, 2, 0)]);
      expect([box(GIANT), box(BEARS)]).toEqual(["5/3", "2/2"]);
      expect(numbers()).toEqual([]);

      await loadImages();
      await pass(16);
      expect(drawn()).toHaveLength(1);
      expect([box(GIANT), box(BEARS)]).toEqual(["3/3", "2/2"]);
      expect(numbers()).toEqual(["−2/+0"]);

      await pass(850);
      expect(box(BEARS)).toBe("4/2");
      expect(numbers()).toEqual(["−2/+0", "+2/+0"]);
    });

    it("change once for two cards, with the last of them", async () => {
      await board(table(card(CARD, SPLITTER), card(SECOND, "Vulshok Morningstar")), 2);
      commit(
        table(card(CARD, SPLITTER, on(BEARS)), card(SECOND, "Vulshok Morningstar", on(BEARS))),
        [attached(BEARS), attached(BEARS, SECOND), reading(BEARS, 4, 2)],
      );
      await loadImages(tile(CARD));
      await pass(900);
      expect(seen(CARD)).toBe(true);
      expect(box(BEARS)).toBe("2/2");
      expect(numbers()).toEqual([]);

      await loadImages();
      await pass(48);
      expect(box(BEARS)).toBe("6/4");
      expect(numbers()).toEqual(["+4/+2"]);
    });

    it("change at once when no card moves", async () => {
      const first = card(SECOND, STRENGTH, on(BEARS));
      await board(table(first, card(CARD, SPLITTER)));
      commit(table(first, card(CARD, SPLITTER, on(BEARS))), [attached(BEARS), reading(BEARS, 2, 0)]);
      expect(box(BEARS)).toBe("5/4");
      expect(numbers()).toEqual(["+2/+0"]);
    });

    it("change at once when the card turns over instead of moving", async () => {
      await board(table(card(CARD, HEIRLOOM)));
      commit(table(card(CARD, BLADE, on(BEARS))), [
        attached(BEARS), { type: "Transformed", data: { object_id: CARD } }, reading(BEARS, 3, 3),
      ]);
      expect(numbers()).toEqual(["+3/+3"]);
    });

    it.each(interruptions)("wait for nothing after %s", async (_name, interrupt) => {
      await board(loose());
      commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
      await loadImages();
      await pass(100);
      act(interrupt);

      expect(useAnimationStore.getState().heldPT.size).toBe(0);
      expect(numbers()).toEqual([]);
      const bears = useGameStore.getState().gameState!.objects[BEARS];
      if (bears.zone === "Battlefield") expect(box(BEARS)).toBe(`${bears.power}/${bears.toughness}`);
    });

    it("show another change to the creature at once", async () => {
      await board(loose());
      commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
      await loadImages();
      await pass(100);

      const state = equipped();
      commit({ ...state, objects: { ...state.objects, [BEARS]: { ...state.objects[BEARS], power: 7, toughness: 5 } } });
      expect(box(BEARS)).toBe("7/5");
      expect(drawn()).toHaveLength(1);
    });

    it("stay held through an update that leaves them alone", async () => {
      await board(loose());
      commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
      await loadImages();
      await pass(100);

      commit(equipped());
      expect(box(BEARS)).toBe("2/2");
    });

    it("take no step from the creatures the cards move between, and leave every other reading its step", () => {
      const events = [unattached(GIANT), attached(BEARS), reading(GIANT, -2, 0), reading(BEARS, 2, 0), reading(SECOND, 1, 1)];
      const shown = (attachmentsMove?: boolean) =>
        normalizeEvents(events, { postEventState: equipped(), attachmentsMove }).flatMap(({ effects }) => effects.map(({ event }) => event));
      expect(shown(true)).toEqual([events[4]]);
      expect(shown()).toEqual(events.slice(2));
    });

    it("keep their step when a card only comes off", () => {
      const events = [unattached(BEARS), reading(BEARS, -2, 0)];
      const steps = normalizeEvents(events, { postEventState: loose(), attachmentsMove: true });
      expect(steps.flatMap(({ effects }) => effects.map(({ event }) => event))).toEqual([events[1]]);
    });
  });

  it("holds up no update with a step of its own", () => {
    expect(normalizeEvents([unattached(GIANT), attached(BEARS)])).toEqual([]);
  });
});
