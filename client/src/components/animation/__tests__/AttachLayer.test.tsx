import { readFileSync } from "node:fs";
import type { ReactElement } from "react";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { motion } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CardType, GameEvent, GameObject, GameState, ManaCost, ObjectId, ViewerInteraction, Zone } from "../../../adapter/types.ts";
import { BOARD_LAND_MS, BOARD_LAND_PRESS_MS } from "../../../animation/boardMotion.ts";
import { planAttachMotion } from "../../../animation/cardAttach.ts";
import { clearCardLandings, rememberCardLanding, takeCardLanding } from "../../../animation/cardLanding.ts";
import { presentPowerToughnessChanged } from "../../../animation/choreography/powerToughnessChanged.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { tilesCoveredBefore } from "../../../animation/tileOwner.ts";
import type { AnimationStep } from "../../../animation/types.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, recommendedPassView } from "../../../test/factories/gameStateFactory.ts";
import { PermanentCard } from "../../board/PermanentCard.tsx";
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
const DELVER = "Delver of Secrets";
const ABERRATION = "Insectile Aberration";

/** jsdom lays nothing out: an element titled `box:left,top,width,height` stands there. */
function boxOf(element: Element) {
  const box = element.getAttribute("title")?.match(/^box:(.*)$/)?.[1].split(",").map(Number);
  if (box) return box;
  // The real PermanentCard supplies no test title.
  if (element.hasAttribute("data-attach-peek")) return [122, 300, 120, 90];
  if (!element.classList.contains("permanent-card-face")) return undefined;
  const id = Number(element.getAttribute("data-permanent-card"));
  return id === CARD ? [122, 300, 120, 90] : HOST_BOXES[id];
}
const HOST_BOXES: Record<ObjectId, number[]> = { [BEARS]: [100, 300, 120, 90], [GIANT]: [300, 300, 120, 90] };
/** Smaller than the creatures, as a row of artifacts can be. */
const LOOSE_BOX = [600, 500, 60, 45];
/** An attached tile shows 22px past its host's right edge. */
const boxFor = (object: GameObject, objects: GameState["objects"]): number[] => {
  const parent = object.attached_to?.type === "Object" ? objects[object.attached_to.data] : undefined;
  const host = parent && boxFor(parent, objects);
  if (!host) return HOST_BOXES[object.id] ?? LOOSE_BOX;
  return [host[0] + 22, ...host.slice(1)];
};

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
  [DELVER]: {
    cost: { type: "Cost", shards: ["Blue"], generic: 0 },
    types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
    power: 1, toughness: 1,
  },
  [ABERRATION]: {
    cost: { type: "NoCost" },
    types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Insect"] },
    power: 3, toughness: 2,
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
          <div key={one.id} data-attach-peek="22" title={`box:${boxFor(one, objects)}`}>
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
/** The angle painted on a flight card, in degrees. */
const angleOf = (card: HTMLElement) => Number(/rotate\((-?[\d.]+)deg\)/.exec(card.style.transform)?.[1]);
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
  planAttachMotion(events);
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

function expectAtRest() {
  expect(layers()).toHaveLength(0);
  expect(document.querySelectorAll("[data-attach-arriving]")).toHaveLength(0);
  expect(flightVeilCovers(useAnimationStore.getState(), CARD, "Stack")).toBe(false);
}

let hidingRule: HTMLStyleElement;

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  useGameStore.getState().reset();
  useGameStore.setState({ lastCommittedSeq: 0, pendingUndoId: null });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, battlefieldCardDisplay: "art_crop", vfxQuality: "full" });
  vi.mocked(useCardImage).mockClear();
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
      value: () => ({ onfinish: null, cancel: () => {} }),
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
  useUiStore.getState().setMobileHandOpen(false);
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
const stale: Array<[string, () => void]> = [
  ["a takeback", () => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 })],
  ["a new game", () => useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 })],
  ["its host leaving", () => useGameStore.setState({
    gameState: table(card(BEARS, "Grizzly Bears", { zone: "Graveyard" }), card(CARD, SPLITTER)),
  })],
];
const interruptions: Array<[string, () => void]> = [
  ["the Equipment leaving", () => useGameStore.setState({ gameState: table() })],
  ["the Equipment coming off", () => useGameStore.setState({ gameState: loose() })],
  ["a pending undo", () => useGameStore.setState({ pendingUndoId: 1 })],
  ["a display change", () => usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" })],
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

  it.each([true, false])("lets the real attachment claim only a refused landing (admitted: %s)", async (admitted) => {
    useGameStore.setState({ gameState: casting(), events: [], eventsPresented: false });
    render(
      <>
        <div data-play-surface="0"><PermanentCard objectId={BEARS} /></div>
        <AttachLayer />
      </>,
    );
    stackEntry();
    const uncover = admitted ? undefined : coverSeat();
    const arrive = vi.fn();
    const dropped = vi.fn();
    rememberCardLanding(CARD, 1, useGameStore.getState().gameSessionGeneration, 1, arrive, dropped);
    planAttachMotion(RESOLVES);
    act(() => {
      useGameStore.setState({ gameState: enchanted(), events: RESOLVES, eventsPresented: true, lastCommittedSeq: 1 });
    });
    await loadImages();
    await pass(16);

    if (admitted) {
      expect(drawn()).toHaveLength(1);
      expect(dropped).toHaveBeenCalledTimes(1);
      expect(arrive).not.toHaveBeenCalled();
    } else {
      expectAtRest();
      expect(arrive).toHaveBeenCalledExactlyOnceWith(tile());
      expect(dropped).not.toHaveBeenCalled();
    }
    uncover?.();
  });

  it.each(["covered seat", "folded", "hidden", "outside fitted row", "clipped strip", "clipped full-card strip", "outside viewport"])(
    "keeps the ordinary landing and presents P/T at commit: %s", async (veto) => {
      if (veto === "clipped full-card strip") usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
      await board(casting(), veto === "folded" ? 0 : 1, { hidden: veto === "hidden" });
      stackEntry();
      const uncover = veto === "covered seat" ? coverSeat() : undefined;
      if (veto === "outside fitted row" || veto.startsWith("clipped")) {
        const row = tile(BEARS).parentElement!;
        row.dataset.battlefieldRow = "";
        row.style.overflowY = "auto";
        // Bears ends at x=220; its attachment alone extends to x=242.
        row.title = veto.startsWith("clipped") ? "box:0,250,220,150" : "box:0,100,800,150";
        Object.defineProperties(row, {
          clientWidth: { value: row.offsetWidth }, clientHeight: { value: row.offsetHeight },
        });
      }
      if (veto === "outside viewport") tile(BEARS).title = `box:100,${window.innerHeight},120,90`;
      const arrive = vi.fn();
      const dropped = vi.fn();
      const generation = useGameStore.getState().gameSessionGeneration;
      rememberCardLanding(CARD, 1, generation, 1, arrive, dropped);
      commit(enchanted(), [...RESOLVES, reading(BEARS, 1, 2)]);

      expectAtRest();
      expect(box(BEARS)).toBe("3/4");
      expect(numbers()).toEqual(["+1/+2"]);
      expect(dropped).not.toHaveBeenCalled();
      uncover?.();
      if (veto === "folded") {
        expect(tile()).toBeNull();
      } else {
        expect(tilesCoveredBefore({}).has(tile())).toBe(false);
        takeCardLanding(CARD, 1, generation, 1, tile());
        expect(arrive).toHaveBeenCalledWith(tile());
        if (veto !== "hidden") expect(seen()).toBe(true);
      }
    },
  );

  it("rises at the host instead of flying from an offscreen source", async () => {
    await board(loose());
    tile().title = `box:600,${window.innerHeight},60,45`;
    commit(equipped(), [attached(BEARS)]);
    await loadImages();
    await pass(16);
    expectCentre([182, 445]);
  });

  it("ends a flight when its host scrolls out of view", async () => {
    await equip();
    expect(drawn()).toHaveLength(1);
    tile(BEARS).title = `box:100,${window.innerHeight},120,90`;
    await pass(16);
    expectAtRest();
  });

  it("ends a full-card flight when only its strip scrolls out of view", async () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    await equip();
    expect(drawn()).toHaveLength(1);
    const row = tile(BEARS).parentElement!;
    row.dataset.boardScrollport = "";
    row.title = "box:0,250,220,150";
    Object.defineProperties(row, { clientWidth: { value: 220 }, clientHeight: { value: 150 } });
    await pass(16);
    expectAtRest();
  });

  it("keeps a re-equip while the tile is projected outside the new host's row", async () => {
    await board(equipped());
    commit(equipped(GIANT), [unattached(BEARS), attached(GIANT)]);
    // The wrapper is at Giant; Motion still paints its child at Bears.
    tile().title = "box:122,300,120,90";
    tile().style.transform = "translateX(-200px)";
    const row = tile(GIANT).parentElement!;
    row.dataset.boardScrollport = "";
    row.title = "box:300,250,200,150";
    Object.defineProperties(row, { clientWidth: { value: 200 }, clientHeight: { value: 150 } });
    await loadImages();
    await pass(16);
    expect(drawn()).toHaveLength(1);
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
    expect(numbers()).toEqual([]);
    const uncover = coverSeat();
    await pass(16);

    expectAtRest();
    expect(tilesCoveredBefore({}).has(tile())).toBe(false);
    uncover();
    expect(seen()).toBe(true);
    expect(box(BEARS)).toBe("3/4");
    await pass(32);
    expect(numbers()).toEqual(["+1/+2"]);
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
    expect(flightVeilCovers(useAnimationStore.getState(), CARD, "Stack")).toBe(false);
  });

  it("lets a host transform as soon as its attachment lands", async () => {
    const aura = card(CARD, STRENGTH, on(BEARS));
    await board(table(card(BEARS, DELVER), card(CARD, STRENGTH, { zone: "Stack" })));
    stackEntry();
    commit(table(card(BEARS, DELVER, { attachments: [CARD], power: 2, toughness: 3 }), aura), RESOLVES);
    await loadImages();
    await pass(850);
    expectAtRest();

    commit(table(card(BEARS, ABERRATION, { attachments: [CARD], power: 4, toughness: 4, transformed: true }), aura), [
      { type: "Transformed", data: { object_id: BEARS } },
    ]);
    expect(tile(BEARS)).toHaveAttribute("data-card-turning");
  });

  it("keeps the whole card up until the tile's picture has decoded", async () => {
    await board(casting());
    stackEntry();
    commit(enchanted(), RESOLVES);
    await loadImages(whole()!);
    await pass(900);

    // Held below the host, in front of its tile, until the tile's picture arrives.
    expect(whole()!.style.opacity).toBe("1");
    expectCentre([182, 445]);
    expect(seen()).toBe(false);
    await pass(200);
    expectCentre([182, 445]);
    expect(whole()!.style.opacity).toBe("1");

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
    expect(getComputedStyle(layer).pointerEvents).toBe("none");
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

  it("takes off at the tapped host's summed angle and lands at the next host's", async () => {
    const giant = card(GIANT, "Hill Giant", { tapped: true, attachments: [CARD], power: 5 });
    await board(table(giant, card(CARD, SPLITTER, on(GIANT))));

    commit(equipped(), [unattached(GIANT), attached(BEARS)]);
    await loadImages();
    await pass(16);

    const [x, ...rest] = HOST_BOXES[GIANT];
    expectCentre(middle([x + 22, ...rest]));
    expect(angleOf(copy())).toBeCloseTo(90, 0);

    await pass(480);
    expect(angleOf(copy())).toBeCloseTo(0, 0);
    await pass(600);
    expectAtRest();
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

  it("does not fly if the Equipment carried an Aura in the preceding snapshot", async () => {
    // The coalesced snapshot also removed the Aura; the equip report alone cannot establish the old topology.
    const aura = card(SECOND, PRODUCTION, on(CARD));
    await board(table(card(CARD, SPLITTER, { attachments: [SECOND] }), aura));
    const after = equipped();
    const change = reading(BEARS, 2, 0);
    const events = [attached(BEARS), change];
    expect(stepReadings(attachSteps(after, events))).toEqual([change]);
    commit(after, events);
    await loadImages();
    await pass(32);
    expectAtRest();
    expect(box(BEARS)).toBe("4/2");
  });

  it("leaves an Aura onto an attached host to the ordinary board", async () => {
    const equipment = card(SECOND, SPLITTER, on(BEARS));
    await board(table(equipment, card(CARD, PRODUCTION, { zone: "Stack" })));
    stackEntry();
    const after = table(
      { ...equipment, attachments: [CARD] },
      card(CARD, PRODUCTION, on(SECOND)),
    );
    const events = [entered("Stack"), attached(SECOND)];
    expect(attachSteps(after, events)).toEqual(attachSteps(after, events, false));
    commit(after, events);
    await loadImages();
    await pass(32);

    expectAtRest();
    expect(whole()).toBeNull();
    expect(tile(SECOND)).toContainElement(tile(CARD));
    expect(box(BEARS)).toBe("4/2");
    expect(seen()).toBe(true);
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
      await vi.waitFor(expectAtRest, { timeout: 4000 });
      expect(tile(host)).toContainElement(tile());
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
    expect(tilesCoveredBefore({}).has(tile(BEARS))).toBe(false);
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
    expectAtRest();
  });

  it("takes off upright and lands at the tapped host's summed angle", async () => {
    const tapped = card(BEARS, "Grizzly Bears", { tapped: true });
    await board(table(tapped, card(CARD, SPLITTER)));
    commit(table({ ...tapped, attachments: [CARD] }, card(CARD, SPLITTER, on(BEARS))), [attached(BEARS)]);
    await loadImages();
    await pass(16);
    expect(angleOf(copy())).toBeCloseTo(0, 0);

    await pass(528);
    expect(angleOf(copy())).toBeCloseTo(90, 0);
    await pass(272);
    const sinking = drawn()[0].querySelector<HTMLElement>(".card-attach-card")!;
    expect(angleOf(sinking)).toBeCloseTo(90, 0);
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

  it("keeps Ardenn's two attachments and their combined reading in the ordinary update", async () => {
    await board(table(card(CARD, SPLITTER), card(SECOND, "Vulshok Morningstar")), 2);
    const after = table(card(CARD, SPLITTER, on(BEARS)), card(SECOND, "Vulshok Morningstar", on(BEARS)));
    const change = reading(BEARS, 4, 2);
    const events = [attached(BEARS), attached(BEARS, SECOND), change];
    expect(stepReadings(attachSteps(after, events))).toEqual([change]);
    commit(after, events);
    await pass(32);
    expectAtRest();
    expect(box(BEARS)).toBe("6/4");
  });

  it.each([...stale, ...interruptions])("ends at once on %s", async (_name, interrupt) => {
    await equip();
    expect(drawn()).toHaveLength(1);

    act(interrupt);

    expectAtRest();
  });

  it("takes a spell's card off the page on a takeback", async () => {
    await enchant();

    act(() => { useGameStore.setState({ gameState: casting() }); });

    expectAtRest();
    expect(whole()).toBeNull();
  });

  it("ends the flight and pays all three readings once on a mid-flight re-equip", async () => {
    await board(loose());
    const first = equipped();
    commit(first, [attached(BEARS), reading(BEARS, 2, 0)]);
    await loadImages();
    await pass(100);
    expect(drawn()).toHaveLength(1);
    expect(numbers()).toEqual([]);

    commit(equipped(GIANT), [
      unattached(BEARS), attached(GIANT),
      reading(BEARS, -2, 0, first.objects[BEARS]), reading(GIANT, 2, 0),
    ]);
    await pass(50);

    expectAtRest();
    expect(numbers()).toEqual(["+2/+0", "−2/+0", "+2/+0"]);
  });

  it("ends with the layer", async () => {
    const view = await enchant();

    view.unmount();

    expectAtRest();
  });

  it("keeps the ordinary reading in Minimal and does not fly if quality rises before commit", async () => {
    await board(loose());
    const after = equipped();
    const change = reading(BEARS, 2, 0);
    const events = [attached(BEARS), change];
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    expect(stepReadings(attachSteps(after, events, planAttachMotion(events)))).toEqual([change]);
    usePreferencesStore.setState({ vfxQuality: "full" });

    act(() => { useGameStore.setState({ gameState: after, events: [...events], eventsPresented: true }); });
    await pass(32);
    expectAtRest();
    expect(box(BEARS)).toBe("4/2");
    expect(numbers()).toEqual([]);
  });

  it("keeps the reading in the ordinary step with the hand drawer open", async () => {
    await board(loose());
    act(() => useUiStore.getState().setMobileHandOpen(true));
    const after = equipped();
    const change = reading(BEARS, 2, 0);
    const events = [attached(BEARS), change];
    expect(stepReadings(attachSteps(after, events, planAttachMotion(events)))).toEqual([change]);
    commit(after, events);
    expectAtRest();
    expect(box(BEARS)).toBe("4/2");
    expect(numbers()).toEqual([]);
  });

  it.each(["before commit", "in flight"])("pays the deferred reading when the drawer opens %s", async (when) => {
    await board(loose());
    const events = [attached(BEARS), reading(BEARS, 2, 0)];
    expect(planAttachMotion(events)).toBe(true);
    if (when === "before commit") act(() => useUiStore.getState().setMobileHandOpen(true));
    act(() => useGameStore.setState({ gameState: equipped(), events, eventsPresented: true }));
    if (when === "in flight") {
      await loadImages();
      await pass(100);
      expect(drawn()).toHaveLength(1);
      act(() => useUiStore.getState().setMobileHandOpen(true));
    }
    expectAtRest();
    expect(box(BEARS)).toBe("4/2");
    expect(numbers()).toEqual(["+2/+0"]);
  });

  it("shows the deferred reading without a flight if quality drops before commit", async () => {
    await board(loose());
    const after = equipped();
    const events = [attached(BEARS), reading(BEARS, 2, 0)];
    expect(stepReadings(attachSteps(after, events, planAttachMotion(events)))).toEqual([]);
    usePreferencesStore.setState({ vfxQuality: "minimal" });

    act(() => { useGameStore.setState({ gameState: after, events: [...events], eventsPresented: true }); });
    await pass(32);
    expectAtRest();
    expect(box(BEARS)).toBe("4/2");
    expect(numbers()).toEqual(["+2/+0"]);
  });

  it("reveals the attachment and releases its held reading when quality drops in flight", async () => {
    await board(loose());
    commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
    await loadImages();
    await pass(32);
    expect(drawn()).toHaveLength(1);
    expect(box(BEARS)).toBe("2/2");

    act(() => usePreferencesStore.setState({ vfxQuality: "minimal" }));
    expectAtRest();
    expect(seen()).toBe(true);
    expect(box(BEARS)).toBe("4/2");
    expect(numbers()).toEqual(["+2/+0"]);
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
    expectAtRest();
  });

  it("keeps the copy inert and hidden from screen readers", async () => {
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

  it("shows both gains once when a second attachment folds while the first flies", async () => {
    const strength = card(CARD, STRENGTH, on(BEARS));
    const equipment = card(SECOND, SPLITTER);
    await board(table(card(CARD, STRENGTH, { zone: "Stack" }), equipment));
    stackEntry();
    const first = table(strength, equipment);
    const resolves = [...RESOLVES, reading(BEARS, 1, 2)];
    expect(stepReadings(attachSteps(first, resolves))).toEqual([]);
    commit(first, resolves);
    await loadImages();
    await pass(100);
    expect(drawn()).toHaveLength(1);
    expect(numbers()).toEqual([]);

    const second = table(strength, card(SECOND, SPLITTER, on(BEARS)));
    const equips = [attached(BEARS, SECOND), reading(BEARS, 2, 0, first.objects[BEARS])];
    expect(stepReadings(attachSteps(second, equips))).toEqual([]);
    commit(second, equips);
    expect(tile(SECOND)).toBeNull();
    expect(box(BEARS)).toBe("5/4");
    expect(numbers()).toEqual(["+1/+2", "+2/+0"]);
    const labels = document.querySelectorAll<HTMLElement>("[data-pt-float]");
    expect(labels[0].style.top).not.toBe(labels[1].style.top);
    await pass(900);
    expectAtRest();
    expect(numbers()).toEqual(["+1/+2", "+2/+0"]);
  });

  async function reEquip() {
    const before = equipped(GIANT);
    await board(before);
    const after = equipped();
    const events = [unattached(GIANT), attached(BEARS), reading(GIANT, -2, 0, before.objects[GIANT]), reading(BEARS, 2, 0)];
    expect(stepReadings(attachSteps(after, events))).toEqual([]);
    commit(after, events);
    expect([box(GIANT), box(BEARS)]).toEqual(["5/3", "2/2"]);
  }

  it("pays the old host's loss if the destination leaves before lift-off", async () => {
    await reEquip();
    commit(table(card(BEARS, "Grizzly Bears", { zone: "Graveyard" }), card(CARD, SPLITTER)));
    expectAtRest();
    expect(box(GIANT)).toBe("3/3");
    expect(numbers()).toEqual(["−2/+0"]);
  });

  it("pays the old host at lift-off and the new host at landing on a plain re-equip", async () => {
    await reEquip();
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
    await board(table(card(CARD, SPLITTER), { ...anthem, zone: "Stack" }, opponent));
    const after = table(card(CARD, SPLITTER, on(BEARS)), anthem, opponent);
    after.objects[BEARS] = { ...after.objects[BEARS], power: 5, toughness: 3 };
    const change = reading(BEARS, 3, 1);
    const events: GameEvent[] = [attached(BEARS), {
      type: "ZoneChanged", data: { object_id: SECOND, from: "Stack", to: "Battlefield" },
    }, change];
    expect(stepReadings(attachSteps(after, events))).toEqual([change]);
    commit(after, events);
    await loadImages();
    await pass(32);

    expectAtRest();
    expect(box(BEARS)).toBe("5/3");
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

  it("keeps the reading in the ordinary step when an attach batch also changes control", async () => {
    await board(table(card(CARD, SPLITTER)));
    const after = equipped();
    after.objects[GIANT] = { ...after.objects[GIANT], controller: 1 };
    const change = reading(BEARS, 2, 0);
    const events: GameEvent[] = [
      attached(BEARS), change,
      { type: "ControllerChanged", data: { object_id: GIANT, old_controller: 0, new_controller: 1 } },
    ];
    // Without the control change the same batch defers the reading.
    expect(stepReadings(attachSteps(after, events.slice(0, 2)))).toEqual([]);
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

    expectAtRest();
    expect([box(BEARS), box(GIANT)]).toEqual(["2/4", "3/5"]);
    await pass(900);
    expect(numbers()).toEqual([]);
  });

  it.each(interruptions)("settles the gain once when interrupted by %s", async (_name, interrupt) => {
    await board(loose());
    commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
    await loadImages();
    await pass(100);
    act(interrupt);
    const bears = useGameStore.getState().gameState!.objects[BEARS];
    expect(box(BEARS)).toBe(`${bears.power}/${bears.toughness}`);
    expect(numbers()).toEqual(["+2/+0"]);
    act(() => useUiStore.getState().setMobileHandOpen(true));
    expect(numbers()).toEqual(["+2/+0"]);
  });

  it.each(stale)("releases held P/T without a stale cue after %s", async (_name, interrupt) => {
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

  it("does not let an older history receipt change the presented attachment batch", async () => {
    await board(loose());
    const after = equipped();
    const events = [attached(BEARS), reading(BEARS, 2, 0)];
    expect(stepReadings(attachSteps(after, events, planAttachMotion(events)))).toEqual([]);
    act(() => {
      useGameStore.setState({
        gameState: after,
        events: [attached(GIANT, SECOND), ...events],
        eventsPresented: true,
        presentedEvents: new Set(events),
      });
    });
    await loadImages();
    await pass(32);
    expect(drawn()).toHaveLength(1);
    expect(box(BEARS)).toBe("2/2");
    await pass(900);
    expect(box(BEARS)).toBe("4/2");
    expect(numbers()).toEqual(["+2/+0"]);
  });

  it.each(["before", "after"])("separates a pump presented %s the attachment gain", async (when) => {
    await board(loose());
    commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
    await loadImages();
    if (when === "after") await pass(900);
    const pump = { event: reading(BEARS, 3, 3, equipped().objects[BEARS]), duration: 150 };
    presentPowerToughnessChanged(pump, {
      stepEffects: [pump], owningStepMs: 150, pace: 1, reduceMotion: false, vfxQuality: "full",
    });
    if (when === "before") await pass(900);
    expect(numbers().sort()).toEqual(["+2/+0", "+3/+3"]);
    const labels = document.querySelectorAll<HTMLElement>("[data-pt-float]");
    expect(labels[0].style.top).not.toBe(labels[1].style.top);
  });

  it("pays the attachment gain immediately when damage is marked", async () => {
    await board(loose());
    commit(equipped(), [attached(BEARS), reading(BEARS, 2, 0)]);
    await loadImages();
    await pass(100);

    const damaged = equipped();
    damaged.objects[BEARS] = { ...damaged.objects[BEARS], damage_marked: 1 };
    commit(damaged);
    expect(numbers()).toEqual(["+2/+0"]);
    expect(box(BEARS)).toBe("4/1");
    await pass(900);
    expect(numbers()).toEqual(["+2/+0"]);
  });

  it("pays the attachment gain once on a new reading and keeps flying", async () => {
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
    expect(numbers()).toEqual(["+2/+0"]);

    await pass(900);
    expect(seen()).toBe(true);
    expect(box(BEARS)).toBe("7/5");
    expect(numbers()).toEqual(["+2/+0"]);
  });

  it("holds up no update with a step of its own", () => {
    expect(normalizeEvents([unattached(GIANT), attached(BEARS)])).toEqual([]);
  });
});
