import { readFileSync } from "node:fs";
import type { ReactElement } from "react";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { motion } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CardType, GameEvent, GameObject, GameState, ManaCost, ObjectId, ViewerInteraction, Zone } from "../../../adapter/types.ts";
import { BOARD_LAND_MS, BOARD_LAND_PRESS_MS } from "../../../animation/boardMotion.ts";
import { attachReadings } from "../../../animation/cardAttach.ts";
import { clearCardLandings, rememberCardLanding, takeCardLanding } from "../../../animation/cardLanding.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { tilesCoveredBefore } from "../../../animation/tileOwner.ts";
import type { AnimationStep } from "../../../animation/types.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, recommendedPassView } from "../../../test/factories/gameStateFactory.ts";
import { ArtCropCard } from "../../card/ArtCropCard.tsx";
import { cardFlightSpecFor } from "../cardVfx/cardFlightSpecs.ts";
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
const SIDEQUEST = "Sidequest: Play Blitzball";
const CHAMPION = "World Champion, Celestial Weapon";
const PARUNS = "Sword of the Paruns";
const CURSE = "Curse of Bloodletting";

/** jsdom lays nothing out: an element titled `box:left,top,width,height` stands there. */
const boxOf = (element: Element) =>
  element.getAttribute("title")?.match(/^box:(.*)$/)?.[1].split(",").map(Number);
const HOST_BOXES: Record<ObjectId, number[]> = { [BEARS]: [100, 300, 120, 90], [GIANT]: [300, 300, 120, 90] };
/** Smaller than the creatures, as a row of artifacts can be. */
const LOOSE_BOX = [600, 500, 60, 45];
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
  [PARUNS]: {
    cost: { type: "Cost", shards: [], generic: 4 },
    types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    power: null, toughness: null,
  },
  [SIDEQUEST]: {
    cost: { type: "Cost", shards: ["Red"], generic: 2 },
    types: { supertypes: [], core_types: ["Enchantment"], subtypes: [] },
    power: null, toughness: null,
  },
  [CHAMPION]: {
    cost: { type: "NoCost" },
    types: { supertypes: ["Legendary"], core_types: ["Artifact"], subtypes: ["Equipment"] },
    power: null, toughness: null, bonus: [2, 0],
  },
  [CURSE]: {
    cost: { type: "Cost", shards: ["Red", "Red"], generic: 3 },
    types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura", "Curse"] },
    power: null, toughness: null,
  },
  Pacifism: {
    cost: { type: "Cost", shards: ["White"], generic: 1 },
    types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    power: null, toughness: null,
  },
  "Glorious Anthem": {
    cost: { type: "Cost", shards: ["White", "White"], generic: 1 },
    types: { supertypes: [], core_types: ["Enchantment"], subtypes: [] },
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
/** A settled boundary reading, without attribution. */
const reading = (id: ObjectId, power: number, toughness: number, before?: GameObject): GameEvent => {
  const base = id === GIANT ? 3 : 2;
  return {
    type: "PowerToughnessChanged",
    data: {
      object_id: id, incarnation: 1, kind: "BoundaryPresentation",
      power: (before?.power ?? base) + power, toughness: (before?.toughness ?? base) + toughness,
      power_delta: power, toughness_delta: toughness,
    },
  };
};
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
function Board({ shown, hidden, glide, seat }: { shown: number; seat: number } & Layout) {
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
        style={object.tapped ? { rotate: 90 } : undefined}
        className={hidden && object.id === CARD ? "invisible" : undefined}
        title={`box:${boxFor(object, objects)}`}
      >
        {attachments.slice(0, shown).map((one) => (
          <div key={one.id} data-attach-peek="22" style={{ transform: object.tapped ? "rotate(-90deg)" : undefined }}>
            {tileFor(one)}
          </div>
        ))}
        <div className="z-10"><ArtCropCard objectId={object.id} keepsFace /></div>
      </motion.div>
    );
  };
  return permanents.filter(({ attached_to: to, controller }) => to == null && controller === seat).map(tileFor);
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
const glows = () => document.querySelectorAll<HTMLElement>(".card-attach-glow");
/** Whether a part of the attached tile shows; its card's face, unless another is named. */
const seen = (id: ObjectId = CARD, part = ":scope > .z-10") => {
  let element = tile(id).querySelector<HTMLElement>(part);
  expect(element).not.toBeNull();
  for (; element; element = element.parentElement) {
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

function commit(gameState: GameState, events: GameEvent[] = [], eventsPresented = true, viewerInteraction: ViewerInteraction | null = null) {
  act(() => { useGameStore.setState({ gameState, events, eventsPresented, viewerInteraction }); });
}

function attachSteps(after: GameState, events: GameEvent[], attachmentsMove = true, viewing?: ViewerInteraction) {
  return normalizeEvents(events, {
    preEventState: useGameStore.getState().gameState,
    postEventState: after,
    attachmentsMove,
    viewerInteraction: viewing,
  });
}

const stepReadings = (steps: readonly AnimationStep[]) => steps.flatMap(({ effects }) =>
  effects.flatMap(({ event }) => event.type === "PowerToughnessChanged" ? [event] : []));

async function board(before: GameState, shown = 1, layout: Layout = {}, attachFirst = false) {
  act(() => { useGameStore.setState({ gameState: before, events: [], eventsPresented: false }); });
  const view = render(
    <>
      {[0, 1, 2].map((seat) => (
        <div key={seat} data-play-surface={seat}>
          <div data-flex-zone="battlefield"><Board shown={shown} seat={seat} {...layout} /></div>
        </div>
      ))}
      {attachFirst ? <><AttachLayer /><CardTurnLayer /></> : <><CardTurnLayer /><AttachLayer /></>}
    </>,
  );
  await loadImages();
  return view;
}

function coverSeat(id = 0) {
  const seat = document.querySelector(`[data-play-surface="${id}"]`)!;
  const picture = document.createElement("div");
  picture.setAttribute("data-seat-hold", "");
  seat.append(picture);
  return () => picture.remove();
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

function finishGlow() {
  act(() => { for (const { animation } of played) animation.onfinish?.(); });
}

function expectAtRest() {
  expect(layers()).toHaveLength(0);
  expect(glows()).toHaveLength(0);
  expect(document.querySelectorAll(`[data-attach-arriving], [data-permanent-card="${BEARS}"][data-tile-held]`)).toHaveLength(0);
  expect(flightVeilCovers(useAnimationStore.getState(), CARD, "Stack")).toBe(false);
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
    const dropped = vi.fn();
    rememberCardLanding(CARD, 1, useGameStore.getState().gameSessionGeneration, 1, arrive, dropped);
    commit(enchanted(), RESOLVES);
    expect(dropped).toHaveBeenCalledTimes(1);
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

  it("shows the attachment without a flight when the seat is covered at takeoff", async () => {
    await board(casting());
    stackEntry();
    const uncover = coverSeat();
    const arrive = vi.fn();
    rememberCardLanding(CARD, 1, useGameStore.getState().gameSessionGeneration, 1, arrive);
    commit(enchanted(), [...RESOLVES, reading(BEARS, 1, 2)]);
    await loadImages();
    await pass(32);

    expect(layers()).toHaveLength(0);
    expect(glows()).toHaveLength(0);
    expect(tilesCoveredBefore({}).has(tile())).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), CARD, "Stack")).toBe(false);
    expect(tile().closest("[data-attach-arriving]")).toBeNull();
    takeCardLanding(CARD, 1, useGameStore.getState().gameSessionGeneration, 1, tile());
    expect(arrive).not.toHaveBeenCalled();
    uncover();
    expect(seen()).toBe(true);
    expect(box(BEARS)).toBe("3/4");
  });

  it("cleans up an active flight when its seat becomes covered", async () => {
    await board(casting());
    stackEntry();
    commit(enchanted(), [...RESOLVES, reading(BEARS, 1, 2)]);
    await loadImages();
    await pass(16);

    expect(drawn()).toHaveLength(1);
    expect(tilesCoveredBefore({}).has(tile())).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), CARD, "Stack")).toBe(true);
    expect(seen()).toBe(false);
    const uncover = coverSeat();
    await pass(16);

    expectAtRest();
    expect(tilesCoveredBefore({}).has(tile())).toBe(false);
    uncover();
    expect(seen()).toBe(true);
    expect(box(BEARS)).toBe("3/4");
  });

  it.each([false, true])("ends on a host's move to another painted seat (refitting: %s)", async (covered) => {
    await equip();
    commit(equipped());
    await pass(32);
    expect(drawn()).toHaveLength(1);
    expect(seen()).toBe(false);

    const uncover = covered ? coverSeat(1) : undefined;
    const after = equipped();
    after.objects[BEARS] = { ...after.objects[BEARS], controller: 1 };
    commit(after); // Act of Aggression moves Bears, not the Equipment's controller.
    await pass(16);

    expect(tile().closest("[data-play-surface]")).toHaveAttribute("data-play-surface", "1");
    expectAtRest();
    uncover?.();
    expect(seen()).toBe(true);
  });

  it("prefers the viewer projection in a synthetic membership mismatch", async () => {
    await board(loose());
    const after = equipped();
    after.objects[CARD] = { ...after.objects[CARD], attached_to: null };
    const view = recommendedPassView("pass");
    const attachedView = {
      ...view, attachmentViews: { [BEARS]: { hostId: BEARS, cards: [{ objectId: CARD, submission: null }] } },
    };
    const events = [attached(BEARS), reading(BEARS, 2, 0)];
    expect(stepReadings(attachSteps(after, events, true, attachedView))).toEqual([]);
    expect(stepReadings(attachSteps(after, events, true, view))).toEqual([events[1]]);
    commit(after, events, true, attachedView);
    await loadImages(tile(BEARS));
    await pass(32);
    expect(drawn()).toHaveLength(1);

    // A newer projection can also rule the membership out while this snapshot stays painted.
    commit(after, [], true, view);
    expectAtRest();
  });

  it("finishes the flight and lands normally with an uncovered seat", async () => {
    await enchant();
    expectCentre(middle([800, 100, 100, 140]));
    expect(seen()).toBe(false);
    await pass(900);

    expect(layers()).toHaveLength(0);
    expect(seen()).toBe(true);
    expect(tile(BEARS).contains(glows()[0])).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), CARD, "Stack")).toBe(false);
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

  it("takes off at the Equipment's painted angle under a tapped host", async () => {
    const giant = card(GIANT, "Hill Giant", { tapped: true, attachments: [CARD], power: 5 });
    await board(table(giant, card(CARD, SPLITTER, on(GIANT))));
    expect(tile().parentElement?.style.transform).toBe("rotate(-90deg)");

    commit(equipped(), [unattached(GIANT), attached(BEARS)]);
    await loadImages();
    await pass(16);

    const [x, ...rest] = HOST_BOXES[GIANT];
    expectCentre(middle([x + 22, ...rest]));
    expect(copy().style.transform).toContain("rotate(0deg)");
  });

  it("leaves the number to its ordinary step when a counter arrives with the attachment", () => {
    const after = enchanted();
    const counter: GameEvent = { type: "CounterAdded", data: { object_id: BEARS, counter_type: "P1P1", count: 1 } };
    const events = [attached(BEARS), reading(BEARS, 2, 3)];
    expect(attachReadings(events, after)).not.toBeNull();
    expect(attachReadings([...events, counter], after)).toBeNull();
  });

  it("leaves re-equipping a card with an Aura and both host readings to the board", async () => {
    const production = card(SECOND, PRODUCTION, on(CARD));
    const reequipped = (host: ObjectId) =>
      table(card(CARD, SPLITTER, { ...on(host), attachments: [SECOND] }), production);
    const before = reequipped(GIANT);
    await board(before);
    const after = reequipped(BEARS);
    const changes = [reading(GIANT, -2, 0, before.objects[GIANT]), reading(BEARS, 2, 0)];
    const events = [unattached(GIANT), attached(BEARS), ...changes];
    expect(attachReadings(events, after)).toBeNull();
    const steps = attachSteps(after, events);
    expect(stepReadings(steps)).toEqual(changes);
    expect(steps).toEqual(attachSteps(after, events, false));

    commit(after, events);
    await loadImages();
    await pass(32);

    expectAtRest();
    expect(tile(BEARS)).toContainElement(tile(CARD));
    expect(tile(CARD)).toContainElement(tile(SECOND));
    expect([box(GIANT), box(BEARS)]).toEqual(["3/3", "4/2"]);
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

  it("sinks to the upright Equipment's angle under a tapped host", async () => {
    const tapped = card(BEARS, "Grizzly Bears", { tapped: true });
    await board(table(tapped, card(CARD, SPLITTER)));
    commit(table({ ...tapped, attachments: [CARD] }, card(CARD, SPLITTER, on(BEARS))), [attached(BEARS)]);
    await loadImages();
    await pass(544);

    expect(copy().style.transform).toContain("rotate(90deg)");
    expect(tile().parentElement?.style.transform).toBe("rotate(-90deg)");
    await pass(272);
    const sinking = drawn()[0].querySelector<HTMLElement>(".card-attach-card")!;
    const angle = /rotate\((-?[\d.]+)deg\)/.exec(sinking.style.transform);
    expect(Number(angle?.[1])).toBeCloseTo(0, 0);
    await pass(32);
    expect(seen()).toBe(true);
  });

  it("leaves Replenish's lone Holy Strength to the graveyard flight and ordinary P/T step", async () => {
    const pre = table(card(CARD, STRENGTH, { zone: "Graveyard" }));
    const post = enchanted();
    const arrival = entered("Graveyard");
    const change = reading(BEARS, 1, 2);
    const events = [arrival, attached(BEARS), change];
    await board(pre);
    expect(stepReadings(attachSteps(post, events))).toEqual([change]);
    const zoneFlight = cardFlightSpecFor(arrival, {
      pre, post, pace: 1, snapshotSeq: 1, owningStepMs: 400, stepEvents: events,
    });
    expect(zoneFlight?.route).toMatchObject({ from: "Graveyard", to: "Battlefield" });

    commit(post, events);
    await loadImages();
    await pass(32);
    expectAtRest();
    expect(seen()).toBe(true);
    expect(box(BEARS)).toBe("3/4");
  });

  it.each<[string, Partial<GameObject>]>([
    ["both states face down", { face_down: true }],
    ["only the new state face down", {}],
  ])("names nothing of a face-down card in synthetic tile geometry (%s)", async (_name, old) => {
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

  it("does not draw a whole card from a face-down origin in synthetic tile geometry", async () => {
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

  it("glows once when Ardenn attaches two loose Equipment at once", async () => {
    await board(table(card(CARD, SPLITTER), card(SECOND, "Vulshok Morningstar")), 2);
    commit(
      table(card(CARD, SPLITTER, on(BEARS)), card(SECOND, "Vulshok Morningstar", on(BEARS))),
      [attached(BEARS), attached(BEARS, SECOND)],
    );
    await loadImages();
    await pass(32);

    const faces = drawn().map((layer) => layer.querySelector(".card-attach-face"));
    expect(faces).toHaveLength(2);
    expect(faces.map((face) => face?.textContent)).toEqual(expect.arrayContaining([
      expect.stringContaining(SPLITTER),
      expect.stringContaining("Vulshok Morningstar"),
    ]));
    expect(seen(CARD)).toBe(false);
    expect(seen(SECOND)).toBe(false);

    await pass(868);
    expect(seen(CARD)).toBe(true);
    expect(seen(SECOND)).toBe(true);
    expect(glows()).toHaveLength(1);
  });

  it("refreshes the cached sink clip when a sibling's badge lands (synthetic staggered geometry)", async () => {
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

  it.each<[string, GameState, GameState, GameEvent[], boolean?]>([
    ["events that are not presented", loose(), equipped(), [attached(BEARS)], false],
    ["an attachment nothing reported", loose(), equipped(), []],
    ["an attachment that came loose", equipped(), loose(), [unattached(BEARS)]],
  ])("plays nothing for %s", async (_name, before, after, events, presented) => {
    await board(before);
    commit(after, events, presented);
    await pass(50);

    expectAtRest();
  });

  it("leaves an Aura on a player to the ordinary zone flight", async () => {
    const pre = table(card(CARD, CURSE, { zone: "Stack" }));
    const post = table(card(CARD, CURSE, { attached_to: { type: "Player", data: 1 } }));
    const arrival = entered("Stack");
    const events: GameEvent[] = [arrival, { type: "Attached", data: { attachment_id: CARD, target: { Player: 1 } } }];
    await board(pre);
    stackEntry();
    expect(cardFlightSpecFor(arrival, { pre, post, pace: 1, snapshotSeq: 1, owningStepMs: 400, stepEvents: events })?.route)
      .toMatchObject({ from: "Stack", to: "Battlefield" });
    commit(post, events);
    await pass(32);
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
      await board(table(card(CARD, SIDEQUEST)), 1, {}, attachFirst);
      const after = table(card(CARD, CHAMPION, on(BEARS)));
      const change = reading(BEARS, 2, 0);
      const events: GameEvent[] = [{ type: "Transformed", data: { object_id: CARD } }, attached(BEARS), change];
      expect(stepReadings(attachSteps(after, events))).toEqual([change]);
      commit(after, events);
      expect(box(BEARS)).toBe("4/2");

      expectAtRest();
      expect(tile()).toHaveAttribute("data-card-turning");
    },
  );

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

    it("glows only for a face-down line in synthetic full-card geometry", async () => {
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

  it.each([
    { name: "Aura", pre: casting, post: enchanted, events: RESOLVES, delta: [1, 2], label: "+1/+2", result: "3/4" },
    { name: "Equip", pre: loose, post: equipped, events: [attached(BEARS)], delta: [2, 0], label: "+2/+0", result: "4/2" },
  ] as const)("holds a plain $name reading until landing and shows it once", async ({ name, pre, post, events, delta, label, result }) => {
    await board(pre());
    if (name === "Aura") stackEntry();
    const after = post();
    const batch = [...events, reading(BEARS, delta[0], delta[1])];
    expect(stepReadings(attachSteps(after, batch))).toEqual([]);
    commit(after, batch);
    await loadImages();
    await pass(500);

    expect(drawn()).toHaveLength(1);
    expect(box(BEARS)).toBe("2/2");
    expect(numbers()).toEqual([]);

    await pass(400);
    expect(seen()).toBe(true);
    expect(box(BEARS)).toBe(result);
    expect(numbers()).toEqual([label]);
  });

  it("pays the old host at lift-off and the new host at landing on a plain re-equip", async () => {
    await board(equipped(GIANT));
    const oldHostReading: GameEvent = { type: "PowerToughnessChanged", data: {
      object_id: GIANT, incarnation: 1, kind: "BoundaryPresentation",
      power: 3, toughness: 3, power_delta: -2, toughness_delta: 0,
    } };
    const after = equipped();
    const events = [unattached(GIANT), attached(BEARS), oldHostReading, reading(BEARS, 2, 0)];
    expect(stepReadings(attachSteps(after, events))).toEqual([]);
    commit(after, events);
    expect([box(GIANT), box(BEARS)]).toEqual(["5/3", "2/2"]);

    await loadImages();
    await pass(32);
    expect(drawn()).toHaveLength(1);
    expect([box(GIANT), box(BEARS)]).toEqual(["3/3", "2/2"]);
    expect(numbers()).toEqual(["−2/+0"]);

    await pass(900);
    expect(box(BEARS)).toBe("4/2");
    expect(numbers()).toEqual(["−2/+0", "+2/+0"]);
  });

  it("keeps the ordinary reading when a coalesced delivery also brings in Glorious Anthem", async () => {
    const anthem = card(SECOND, "Glorious Anthem");
    const opponent = card(GIANT, "Hill Giant", { owner: 1, controller: 1 });
    await board(table(card(CARD, STRENGTH, { zone: "Stack" }), { ...anthem, zone: "Stack" }, opponent));
    stackEntry();
    const after = table(card(CARD, STRENGTH, on(BEARS)), anthem, opponent);
    after.objects[BEARS] = { ...after.objects[BEARS], power: 4, toughness: 5 };
    const change = reading(BEARS, 2, 3);
    const events: GameEvent[] = [...RESOLVES, {
      type: "ZoneChanged", data: { object_id: SECOND, from: "Stack", to: "Battlefield" },
    }, change];
    expect(stepReadings(attachSteps(after, events))).toEqual([change]);
    commit(after, events);
    await loadImages();
    await pass(32);

    expect(drawn()).toHaveLength(1);
    expect(box(BEARS)).toBe("4/5");
    expect(numbers()).toEqual([]);
  });

  it("keeps the ordinary readings when Replenish returns both Anthem and Pacifism", async () => {
    const aura = card(CARD, "Pacifism");
    const anthem = card(SECOND, "Glorious Anthem");
    await board(table({ ...aura, zone: "Graveyard" }, { ...anthem, zone: "Graveyard" }));
    const after = table({ ...aura, ...on(BEARS) }, anthem);
    after.objects[BEARS] = { ...after.objects[BEARS], power: 3, toughness: 3 };
    after.objects[GIANT] = { ...after.objects[GIANT], power: 4, toughness: 4 };
    const changes = [reading(BEARS, 1, 1), reading(GIANT, 1, 1)];
    const events: GameEvent[] = [entered("Graveyard"), attached(BEARS), {
      type: "ZoneChanged", data: { object_id: SECOND, from: "Graveyard", to: "Battlefield" },
    }, ...changes];
    const steps = attachSteps(after, events);
    expect(stepReadings(steps)).toEqual(changes);
    expect(steps).toEqual(attachSteps(after, events, false));
    commit(after, events);
    await pass(32);

    expectAtRest();
    expect([box(BEARS), box(GIANT)]).toEqual(["3/3", "4/4"]);
  });

  it("keeps the reading in the ordinary step when an attach batch also changes control", () => {
    const after = equipped();
    after.objects[GIANT] = { ...after.objects[GIANT], controller: 1 };
    const change = reading(BEARS, 2, 0);
    const events: GameEvent[] = [
      attached(BEARS), change,
      { type: "ControllerChanged", data: { object_id: GIANT, old_controller: 0, new_controller: 1 } },
    ];
    expect(stepReadings(attachSteps(after, events))).toEqual([change]);
  });

  it("keeps both readings in the ordinary step when Sword of the Paruns buffs another creature", async () => {
    await board(table(card(CARD, PARUNS)));
    const after = table(card(CARD, PARUNS, on(BEARS)));
    after.objects[BEARS] = { ...after.objects[BEARS], toughness: 4 };
    after.objects[GIANT] = { ...after.objects[GIANT], toughness: 5 };
    const changes = [reading(BEARS, 0, 2), reading(GIANT, 0, 2)];
    const events = [attached(BEARS), ...changes];
    const steps = attachSteps(after, events);
    expect(stepReadings(steps)).toEqual(changes);
    expect(steps).toEqual(attachSteps(after, events, false));
    commit(after, events);
    await loadImages();
    await pass(32);

    expect(drawn()).toHaveLength(1);
    expect([box(BEARS), box(GIANT)]).toEqual(["2/4", "3/5"]);
    await pass(900);
    expect(numbers()).toEqual([]);
  });

  it.each(interruptions)("releases held P/T without a stale cue after %s", async (_name, interrupt) => {
    await board(loose());
    commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
    await loadImages();
    await pass(100);
    expect(box(BEARS)).toBe("2/2");
    act(interrupt);

    expect(numbers()).toEqual([]);
    const bears = useGameStore.getState().gameState!.objects[BEARS];
    if (bears.zone === "Battlefield") expect(box(BEARS)).toBe(`${bears.power}/${bears.toughness}`);
  });

  it("holds P/T through another update that leaves it alone, but not through a new reading", async () => {
    await board(loose());
    commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
    await loadImages();
    await pass(100);

    commit(equipped());
    expect(box(BEARS)).toBe("2/2");
    const after = equipped();
    const change = reading(BEARS, 3, 3, after.objects[BEARS]);
    after.objects[BEARS] = { ...after.objects[BEARS], power: 7, toughness: 5 };
    expect(stepReadings(attachSteps(after, [change]))).toEqual([change]);
    commit(after, [change]);
    expect(box(BEARS)).toBe("7/5");
    expect(drawn()).toHaveLength(1);
    expect(numbers()).toEqual([]);

    await pass(900);
    expect(seen()).toBe(true);
    expect(numbers()).toEqual([]);
  });

  it("holds up no update with a step of its own", () => {
    expect(normalizeEvents([unattached(GIANT), attached(BEARS)])).toEqual([]);
  });
});
