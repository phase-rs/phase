import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameState, MulliganDecisionPhase } from "../../../../adapter/types.ts";
import { useAnimationStore } from "../../../../stores/animationStore.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers } from "../../../../test/factories/gameStateFactory.ts";
import { objectAnchorSelector } from "../../../../utils/objectAnchorSelector.ts";
import { DRAWER_REORDER_STRIP_CLASS, SLIM_HAND_RAISE_PX } from "../../../hand/handFanPresentation.ts";
import {
  createDrawRaiseFollower,
  createHandSettleTracker,
  drawAnchors,
  drawHandSurface,
  drawHandRaise,
  faceImages,
  faceImagesSettled,
  isDrawerHandCard,
  measureCardPose,
  measureDrawHand,
  measureDrawHandCard,
  measureQuietRemovalCardPose,
  measureSurface,
  ownNode,
  provisionalNode,
  resolveAim,
  resolveDrawAim,
  sourceElement,
  zoneSurface,
} from "../cardAnchors.ts";
import type { CardFlightRoute } from "../cardFlightSpecs.ts";

const X = 7;
const ORIGIN = new DOMRect(0, 0, 1000, 800);
const CAST: CardFlightRoute = { from: "Hand", to: "Stack", ownerId: 0 };
const RESOLVE: CardFlightRoute = { from: "Stack", to: "Battlefield", ownerId: 0 };
/** A cast from `from` by player 0. */
const castFrom = (from: CardFlightRoute["from"]): CardFlightRoute => ({ ...CAST, from });

interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** Lays `el` out: happy-dom reports zero size and position for every node. */
function layOut(el: HTMLElement, { left, top, width, height }: Box) {
  Object.defineProperty(el, "offsetWidth", { configurable: true, value: width });
  Object.defineProperty(el, "offsetHeight", { configurable: true, value: height });
  el.getBoundingClientRect = () => new DOMRect(left, top, width, height);
}

function mount(attributes: Record<string, string>, box: Box | null = { left: 0, top: 0, width: 63, height: 88 }, parent: HTMLElement = document.body) {
  const el = document.createElement("div");
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  if (box) layOut(el, box);
  parent.appendChild(el);
  return el;
}

afterEach(() => {
  useGameStore.setState({ gameState: null, gameMode: null });
  useAnimationStore.getState().setAnimationNewState(null);
  useUiStore.setState({ mobileHandOpen: false, handFilter: "none" });
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

describe("zone-scoped anchors", () => {
  it("resolves a Hand surface to the visible drawer card while the drawer is open, else the fan card", () => {
    const fan = mount({ "data-hand-card": "", "data-object-id": String(X) });
    const drawer = mount({ "data-draw-drawer-hand": "0" }, { left: 0, top: 400, width: 400, height: 300 });
    const drawerCard = mount(
      { "data-draw-hand-card": String(X), "data-object-id": String(X) },
      { left: 40, top: 440, width: 63, height: 88 },
      drawer,
    );

    useUiStore.setState({ mobileHandOpen: false });
    expect(zoneSurface("Hand", X, 0)).toBe(fan);
    expect(sourceElement(CAST, X)).toBe(fan);
    expect(isDrawerHandCard(fan)).toBe(false);

    useUiStore.setState({ mobileHandOpen: true });
    expect(zoneSurface("Hand", X, 0)).toBe(drawerCard);
    expect(sourceElement(CAST, X)).toBe(drawerCard);
    expect(isDrawerHandCard(drawerCard)).toBe(true);
  });

  it("F3: clips a drawer card's quiet-removal anchor to the drawer grid", () => {
    const drawer = mount({ "data-draw-drawer-hand": "0" }, { left: 0, top: 400, width: 400, height: 300 });
    const card = mount(
      { "data-draw-hand-card": String(X), "data-object-id": String(X) },
      { left: 40, top: 322, width: 63, height: 88 },
      drawer,
    );
    useUiStore.setState({ mobileHandOpen: true });
    // Fully on screen, but only its bottom 10 px shows inside the drawer grid.
    expect(measureQuietRemovalCardPose(card, ORIGIN, "Hand", ORIGIN)).toBeNull();

    // 48 px of the card (54%) shows inside the grid: enough to depart from it.
    layOut(card, { left: 40, top: 360, width: 63, height: 88 });
    expect(measureQuietRemovalCardPose(card, ORIGIN, "Hand", ORIGIN)).toEqual({
      x: 40 + 63 / 2, y: 360 + 88 / 2, w: 63, h: 88, angleDeg: 0,
    });
  });

  it("V3-5a: one id in four zones resolves to each route's own zone node", () => {
    const hand = mount({ "data-hand-card": "", "data-object-id": String(X) });
    const stack = mount({ "data-stack-entry": String(X), "data-object-id": String(X) });
    const pile = mount({ "data-graveyard-pile": "1", "data-grouped-ids": `3 ${X}` });
    const permanent = mount({ "data-permanent-card": String(X), "data-object-id": String(X) });
    // Positive control: the generic selector really does collide.
    expect(document.querySelectorAll(objectAnchorSelector(X)).length).toBeGreaterThan(1);

    expect(sourceElement(CAST, X)).toBe(hand);
    expect(sourceElement(RESOLVE, X)).toBe(stack);
    expect(ownNode(CAST, X)).toBe(stack);
    expect(ownNode(RESOLVE, X)).toBe(permanent);
    expect(ownNode({ from: "Stack", to: "Graveyard", ownerId: 1 }, X)).toBe(pile);
  });

  it("lands a draw on the angled hand face but keeps the slot as the destination node", () => {
    const hand = mount({ "data-hand-card": "", "data-object-id": String(X) });
    hand.style.opacity = "0.8";
    const face = mount({ "data-card-carry": "" }, { left: 130, top: 186, width: 84, height: 100 }, hand);
    face.style.width = "63px";
    face.style.height = "88px";
    face.style.transform = "rotate(-13deg)";

    const aim = resolveAim({ from: "Library", to: "Hand", ownerId: 0 }, X, ORIGIN, null);
    expect(aim.kind).toBe("own");
    if (aim.kind !== "own") throw new Error("the draw must have a hand destination");
    expect(aim.el).toBe(hand);
    expect(aim.opacity).toBeCloseTo(0.8);
    expect(aim.pose).toMatchObject({ x: 172, y: 236 });
    expect(aim.pose.w).toBeCloseTo(63);
    expect(aim.pose.h).toBeCloseTo(88);
    expect(aim.pose.angleDeg).toBeCloseTo(-13);
  });

  it("follows a hand face slid aside inside its carry", () => {
    const hand = mount({ "data-hand-card": "", "data-object-id": String(X) });
    const carry = mount({ "data-card-carry": "" }, { left: 130, top: 186, width: 63, height: 88 }, hand);
    const slid = mount({}, { left: 160, top: 186, width: 63, height: 88 }, carry);
    mount({ "data-hand-card-face": "" }, { left: 160, top: 186, width: 63, height: 88 }, slid);

    const aim = resolveAim({ from: "Library", to: "Hand", ownerId: 0 }, X, ORIGIN, null);
    if (aim.kind !== "own") throw new Error("the draw must have a hand destination");
    expect(aim.el).toBe(hand);
    expect(aim.pose.x).toBeCloseTo(160 + 63 / 2);
  });

  it.each(["Graveyard", "Exile"] as const)("departs a %s wing card from its fanned face", (zone) => {
    const wing = mount({ "data-zone-fan-card": zone, "data-object-id": String(X) });
    const face = mount({ "data-card-carry": "" }, { left: 200, top: 90, width: 100, height: 126 }, wing);
    face.style.width = "63px";
    face.style.height = "88px";
    face.style.transform = "rotate(-11deg)";

    const source = sourceElement({ ...CAST, from: zone }, X);
    expect(source).toBe(wing);
    const pose = measureCardPose(source!, new DOMRect(10, 20, 1000, 800));
    expect(pose.angleDeg).toBeCloseTo(-11);
    expect(pose.w).toBeCloseTo(63);
  });

  it("takes cast departure geometry from the translated, scaled carry face instead of the slot", () => {
    const hand = mount({ "data-hand-card": "", "data-object-id": String(X) });
    const face = mount({ "data-card-carry": "" }, { left: 200, top: 90, width: 100, height: 126 }, hand);
    face.style.width = "63px";
    face.style.height = "88px";
    face.style.transform = "rotate(7deg) scale(1.21)";

    const source = sourceElement(CAST, X);
    expect(source).toBe(hand);
    const pose = measureCardPose(source!, new DOMRect(10, 20, 1000, 800));
    expect(pose).toMatchObject({ x: 240, y: 133 });
    expect(pose.w).toBeCloseTo(63 * 1.21);
    expect(pose.h).toBeCloseTo(88 * 1.21);
    expect(pose.angleDeg).toBeCloseTo(7);
  });

  it("V3-5a: a coalesced stack entry stands in for its member", () => {
    const representative = mount({ "data-stack-entry": "9", "data-grouped-ids": `9 ${X}` });

    expect(ownNode(CAST, X)).toBe(representative);
    expect(sourceElement(RESOLVE, X)).toBe(representative);
  });

  it("V3-5b: a held (zero-width) hand card, command-zone and drawer ids, and a pending stack entry are no cast source", () => {
    mount({ "data-hand-card": "", "data-object-id": String(X) }, { left: 0, top: 0, width: 0, height: 88 });
    mount({ "data-object-id": String(X), "data-command-zone": "" });
    mount({ "data-object-id": String(X), "data-mobile-hand-drawer": "" });
    mount({ "data-stack-entry": String(X) });

    expect(sourceElement(CAST, X)).toBeNull();
    expect(sourceElement(castFrom("Command"), X)).toBeNull();

    // Reach guard: a laid-out hand card is found.
    const visibleHand = mount({ "data-hand-card": "", "data-object-id": String(X) });
    expect(sourceElement(CAST, X)).toBe(visibleHand);
  });

  it("V3-5b: each origin zone's surface is its card, else what stands in for it, in priority order", () => {
    const library = mount({ "data-library-pile": "0" });
    expect(sourceElement(castFrom("Library"), X)).toBe(library);
    const top = mount({ "data-grouped-ids": String(X) }, undefined, library);
    expect(sourceElement(castFrom("Library"), X)).toBe(top);

    const pile = mount({ "data-graveyard-pile": "0", "data-grouped-ids": String(X) });
    expect(sourceElement(castFrom("Graveyard"), X)).toBe(pile);
    expect(sourceElement(castFrom("Exile"), X)).toBeNull();
    // A fan card is a surface only for the zone it is tagged with, so a
    // graveyard card moving to exile never lands on its own origin.
    const fan = mount({ "data-zone-fan-card": "Graveyard", "data-object-id": String(X) });
    expect(sourceElement(castFrom("Graveyard"), X)).toBe(fan);
    expect(sourceElement(castFrom("Exile"), X)).toBeNull();
    fan.setAttribute("data-zone-fan-card", "Exile");
    expect(sourceElement(castFrom("Exile"), X)).toBe(fan);
    expect(sourceElement(castFrom("Graveyard"), X)).toBe(pile);

    const opponent = mount({ "data-opponent-hand-card": String(X) });
    expect(sourceElement(CAST, X)).toBe(opponent);
    const hand = mount({ "data-hand-card": "", "data-object-id": String(X) });
    expect(sourceElement(CAST, X)).toBe(hand);
  });

  it("V11-6: a card's exile surface is its ghost under its holder, else its fan card, else its owner's pile", () => {
    const toExile = { from: "Hand", to: "Exile", ownerId: 1 } as const;
    mount({ "data-exile-pile": "0" });
    expect(ownNode(toExile, X)).toBeNull();
    const pile = mount({ "data-exile-pile": "1" });
    expect(ownNode(toExile, X)).toBe(pile);
    mount({ "data-zone-fan-card": "Graveyard", "data-object-id": String(X) });
    expect(ownNode(toExile, X)).toBe(pile);
    const fan = mount({ "data-zone-fan-card": "Exile", "data-object-id": String(X) });
    expect(ownNode(toExile, X)).toBe(fan);
    const ghost = mount({ "data-exile-ghost": String(X) });
    expect(ownNode(toExile, X)).toBe(ghost);
    expect(sourceElement({ from: "Exile", to: "Hand", ownerId: 1 }, X)).toBe(ghost);
  });

  it("V3-5c: of two permanent nodes the first laid out one wins, in document order", () => {
    const collapsed = mount({ "data-permanent-card": String(X) }, { left: 0, top: 0, width: 0, height: 0 });
    const overview = mount({ "data-permanent-card": String(X) });
    expect(ownNode(RESOLVE, X)).toBe(overview);

    layOut(collapsed, { left: 5, top: 5, width: 63, height: 88 });
    expect(ownNode(RESOLVE, X)).toBe(collapsed);
  });

  it("V3-5d: provisional aims stand in until the own node exists", () => {
    const origin = ORIGIN;
    const hold = resolveAim(CAST, X, origin, null);
    expect(hold).toEqual({ kind: "hold" });

    const remembered = { x: 1, y: 2, w: 63, h: 88, angleDeg: 0 };
    expect(resolveAim(CAST, X, origin, remembered))
      .toEqual({ kind: "provisional", el: null, pose: remembered });
    // Only a flight onto the stack remembers a stack pose.
    expect(resolveAim(RESOLVE, X, origin, remembered)).toEqual({ kind: "hold" });

    mount({ "data-stack-entry": "1" });
    const last = mount({ "data-stack-entry": "2" });
    expect(provisionalNode(CAST)).toBe(last);
    expect(resolveAim(CAST, X, origin, remembered)).toMatchObject({ kind: "provisional", el: last });

    const pile = mount({ "data-graveyard-pile": "1", "data-grouped-ids": "3" });
    const route = { from: "Stack", to: "Graveyard", ownerId: 1 } as const;
    expect(resolveAim(route, X, origin, null)).toMatchObject({ kind: "provisional", el: pile });
    expect(ownNode(route, X)).toBeNull();
    pile.setAttribute("data-grouped-ids", `3 ${X}`);
    expect(resolveAim(route, X, origin, null)).toMatchObject({ kind: "own", el: pile });
  });

  it("V8-10: a permanent's face excludes its attachments' and exile ghosts' faces", () => {
    const host = mount({ "data-permanent-card": String(X) });
    const attachment = mount({ "data-permanent-card": "9" }, undefined, host);
    const ghost = mount({ "data-exile-ghost": "10" }, undefined, host);
    const face = (parent: HTMLElement) => {
      const img = document.createElement("img");
      layOut(img, { left: 0, top: 0, width: 63, height: 88 });
      parent.appendChild(img);
      return img;
    };
    face(attachment);
    face(ghost);
    expect(faceImages(host)).toEqual([]);

    const own = face(host);
    expect(faceImages(host)).toEqual([own]);
    // A surface with no nested card keeps every face, as a pile does.
    expect(faceImages(attachment)).toHaveLength(1);
  });

  it("V3-5e: a pose is canvas-local, scaled and rotated by its ancestors", () => {
    const scaled = mount({}, null);
    scaled.style.transform = "scale(1.5)";
    const rotated = mount({ "data-permanent-card": String(X) }, { left: 110, top: 220, width: 60, height: 80 }, scaled);
    rotated.style.transform = "rotate(30deg)";

    const pose = measureCardPose(rotated, new DOMRect(10, 20, 500, 500));

    expect(pose.x).toBeCloseTo(110 + 30 - 10, 6);
    expect(pose.y).toBeCloseTo(220 + 40 - 20, 6);
    expect(pose.w).toBeCloseTo(60 * 1.5, 6);
    expect(pose.h).toBeCloseTo(80 * 1.5, 6);
    expect(pose.angleDeg).toBeCloseTo(30, 2);
  });

  it("sizes a mulligan-review landing in zoomed viewport pixels without scaling its measured center again", () => {
    const panel = mount({ "data-mulligan-panel": "open" }, null);
    const review = mount({ "data-draw-review-hand": "0" }, null, panel);
    const card = mount({ "data-draw-hand-card": String(X) }, { left: 120, top: 200, width: 120, height: 168 }, review);
    Object.defineProperties(card, { offsetWidth: { value: 160 }, offsetHeight: { value: 224 } });
    const real = window.getComputedStyle.bind(window);
    vi.spyOn(window, "getComputedStyle").mockImplementation((el) => {
      const style = real(el);
      if (el !== review) return style;
      return new Proxy(style, {
        get: (target, key) => key === "getPropertyValue"
          ? (name: string) => name === "zoom" ? "0.75" : target.getPropertyValue(name)
          : Reflect.get(target, key),
      });
    });

    expect(measureDrawHandCard(card).pose).toEqual({ x: 180, y: 284, w: 120, h: 168, angleDeg: 0 });
  });

  it.each([false, true])("predicts an empty fan's grown draw slot on the board (opening drawer: %s)", (openingDrawer) => {
    const CARD_H = 227.36;
    const CONTAINER_TOP = 700;
    const EMPTY_H = 113.68;
    const PADDING = 4;
    const card = buildGameObject({ id: 50, owner: 0, zone: "Hand" });
    useAnimationStore.getState().setAnimationNewState(buildGameState({
      objects: buildObjectMap(card),
      players: buildPlayers([{ id: 0, hand: [50] }, { id: 1 }]),
    }));
    usePreferencesStore.setState({ handSort: "none" });
    useUiStore.setState({ handFilter: "none", mobileHandOpen: openingDrawer });
    if (openingDrawer) {
      mount({ "data-draw-drawer-hand": "0" }, { left: 0, top: window.innerHeight, width: 400, height: 300 });
    }

    // An empty hand whose container is still collapsed to its min-height.
    const container = document.createElement("div");
    container.setAttribute("data-player-hand", "");
    container.setAttribute("data-draw-hand", "0");
    container.style.paddingTop = `${PADDING}px`;
    container.style.paddingBottom = `${PADDING}px`;
    Object.defineProperty(container, "offsetWidth", { configurable: true, value: 1000 });
    container.getBoundingClientRect = () => new DOMRect(0, CONTAINER_TOP, 1000, EMPTY_H);
    const lift = document.createElement("div");
    lift.setAttribute("data-hand-lift", "");
    lift.style.top = "0px";
    lift.style.transform = "none";
    container.append(lift);
    document.body.append(container);

    // Lay the probe row out the way a browser would: its slot bottom lands on
    // the row's bottom, and the hand container is top-anchored, so a taller
    // real hand pushes the row's bottom down.
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const row = this.parentElement;
      if (row?.style.position === "absolute" && row.parentElement === container) {
        const rowTop = row.style.top
          ? CONTAINER_TOP + parseFloat(row.style.top)
          : CONTAINER_TOP + EMPTY_H - parseFloat(row.style.bottom) - CARD_H;
        const shift = /translateY\((-?[\d.]+)px\)/.exec(this.style.transform)?.[1];
        Object.defineProperty(this, "offsetWidth", { configurable: true, value: 156.8 });
        Object.defineProperty(this, "offsetHeight", { configurable: true, value: CARD_H });
        return new DOMRect(0, rowTop + (shift ? parseFloat(shift) : 0), 156.8, CARD_H);
      }
      return new DOMRect(0, CONTAINER_TOP, 1000, EMPTY_H);
    });

    const pose = measureDrawHand(0).get(50);

    expect(pose).toBeDefined();
    const anchors = drawAnchors({ from: "Library", to: "Hand", ownerId: 0 }, 50, pose!);
    expect(anchors.layer).toBe("board");
    expect(anchors.to.y).toBeCloseTo(CONTAINER_TOP + PADDING + 48 + CARD_H / 2, 2);

    // The hand's row is on its way from 0 to -208px and has come as far as -50px.
    const gliding = document.createElement("div");
    gliding.setAttribute("data-flex-zone", "playerHandRow");
    gliding.style.left = "-50px";
    gliding.getAnimations = () => [{
      transitionProperty: "left",
      effect: { getKeyframes: () => [{ left: "0px" }, { left: "-208px" }] },
    } as unknown as Animation];
    container.replaceWith(gliding);
    gliding.append(container);
    expect(measureDrawHand(0).get(50)!.x).toBeCloseTo(pose!.x - 158, 2);
  });

  it.each([
    { gameMode: "online", handFilter: "none", slots: 2, reorderStrips: 2 },
    { gameMode: "spectate", handFilter: "none", slots: 2, reorderStrips: 0 },
    // Neither card is a land. A watched hand ignores the watcher's own filter.
    { gameMode: "online", handFilter: "lands", slots: 0, reorderStrips: 0 },
    { gameMode: "spectate", handFilter: "lands", slots: 2, reorderStrips: 0 },
  ] as const)("lays the open drawer out as the drawer does: $gameMode, filter $handFilter", ({ gameMode, handFilter, slots, reorderStrips }) => {
    const ids = [50, 51];
    useAnimationStore.getState().setAnimationNewState(buildGameState({
      objects: buildObjectMap(...ids.map((id) => buildGameObject({ id, owner: 0, zone: "Hand" }))),
      players: buildPlayers([{ id: 0, hand: ids }, { id: 1 }]),
    }));
    useGameStore.setState({ gameMode });
    usePreferencesStore.setState({ handSort: "none" });
    useUiStore.setState({ handFilter, mobileHandOpen: true });
    const drawer = mount({ "data-draw-drawer-hand": "0" }, { left: 0, top: 100, width: 400, height: 300 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => new DOMRect(0, 100, 170, 238));
    const append = vi.spyOn(drawer, "append");

    measureDrawHand(0);

    const projected = append.mock.calls[0][0] as HTMLElement;
    expect(projected.children).toHaveLength(slots);
    // The buttons that move a card make each slot taller; a watcher has none.
    expect(projected.getElementsByClassName(DRAWER_REORDER_STRIP_CLASS)).toHaveLength(reorderStrips);
  });

  it("predicts an opponent's next hand slot in the fan, one pose per card and the new card last", () => {
    // Seat 1's hand holds two cards and the engine's committed hand adds a third.
    const ids = [201, 202, 203];
    useAnimationStore.getState().setAnimationNewState(buildGameState({
      objects: buildObjectMap(...ids.map((id) => buildGameObject({ id, owner: 1, zone: "Hand" }))),
      players: buildPlayers([{ id: 0 }, { id: 1, hand: ids }]),
    }));
    const container = document.createElement("div");
    container.setAttribute("data-opponent-hand", "1");
    Object.defineProperty(container, "offsetWidth", { configurable: true, value: 1000 });
    container.getBoundingClientRect = () => new DOMRect(0, 0, 1000, 120);
    const live = ids.slice(0, 2).map((id) => {
      const card = document.createElement("div");
      card.setAttribute("data-opponent-hand-card", String(id));
      Object.defineProperty(card, "offsetWidth", { configurable: true, value: 60 });
      card.getBoundingClientRect = () => new DOMRect(0, 0, 60, 84);
      container.append(card);
      return card;
    });
    document.body.append(container);
    // Lay each slot of the inert prediction row out one card-width right of the last.
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const row = this.parentElement;
      if (row?.style.position === "absolute" && row.parentElement === container) {
        const index = [...row.children].indexOf(this);
        Object.defineProperty(this, "offsetWidth", { configurable: true, value: 60 });
        Object.defineProperty(this, "offsetHeight", { configurable: true, value: 84 });
        return new DOMRect(100 + index * 40, 10, 60, 84);
      }
      return new DOMRect(0, 0, 1000, 120);
    });

    const poses = measureDrawHand(1);

    expect([...poses.keys()]).toEqual(ids);
    expect(poses.get(203)!.x).toBeGreaterThan(poses.get(202)!.x);
    // The probe row is gone and the live cards are untouched.
    expect([...container.children]).toEqual(live);
    // The landing node is the opponent's rendered card, not the local fan's.
    expect(drawHandSurface(201, 1)).toBe(live[0]);
    expect(drawHandSurface(203, 1)).toBeNull();
    expect(drawHandSurface(201, 0)).toBeNull();
  });

  it("marks a draw into an opponent's row by what the board shows, not by which seat the viewer is", () => {
    const row = (attribute: string, seat: number) => {
      const el = document.createElement("div");
      el.setAttribute(attribute, String(seat));
      Object.defineProperty(el, "offsetWidth", { configurable: true, value: 1000 });
      el.getBoundingClientRect = () => new DOMRect(0, 0, 1000, 120);
      document.body.append(el);
    };
    row("data-opponent-hand", 1);
    // Seat 2's hand is the one at the bottom: a spectator's seat 0, or a controlled turn's player.
    row("data-draw-hand", 2);
    const pose = { x: 300, y: 200, w: 120, h: 168, angleDeg: 0 };
    const anchors = (ownerId: number) => drawAnchors({ from: "Library", to: "Hand", ownerId }, 101, pose);

    expect(anchors(1).opponentRow).toBe(true);
    expect(anchors(2).opponentRow).toBeUndefined();
    expect(anchors(3).opponentRow).toBeUndefined();

    useGameStore.setState({ gameState: buildGameState({ active_player: 2, turn_decision_controller: 0 }) });
    useUiStore.setState({ mobileHandOpen: true });
    expect(anchors(1)).toMatchObject({ layer: "board", opponentRow: true });
    expect(anchors(2)).toMatchObject({ layer: "board", to: pose });
  });

  it("predicts no poses or board layer for a simultaneous-mulligan redraw whose review row is not on screen yet", () => {
    const ids = [101, 102, 103, 104, 105, 106, 107];
    const cards = ids.map((id) => buildGameObject({
      id, name: id === 101 ? "Dandân" : "Island", owner: 1, zone: "Hand",
    }));
    const reviewWaiting = {
      type: "MulliganDecision" as const,
      data: {
        pending: [{ player: 1, mulligan_count: 1, phase: { type: "Declare" as const } }],
        free_first_mulligan: false,
      },
    };
    useAnimationStore.getState().setAnimationNewState(buildGameState({
      objects: buildObjectMap(...cards),
      players: buildPlayers([{ id: 0 }, { id: 1, hand: ids }]),
      waiting_for: reviewWaiting,
    }));
    usePreferencesStore.setState({ handSort: "none" });
    useUiStore.setState({ handFilter: "none", mobileHandOpen: false });

    // Seat 1's board hand is behind the pre-commit "opponent deciding" view.
    const CONTAINER_TOP = 500;
    const container = document.createElement("div");
    container.setAttribute("data-player-hand", "");
    container.setAttribute("data-draw-hand", "1");
    Object.defineProperty(container, "offsetWidth", { configurable: true, value: 1000 });
    container.getBoundingClientRect = () => new DOMRect(0, CONTAINER_TOP, 1000, 227);
    document.body.append(container);
    // Lay the board prediction row out as a browser would, so the old fallback
    // would have produced poses without the fix.
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const row = this.parentElement;
      if (row?.style.position === "absolute" && row.parentElement === container) {
        Object.defineProperty(this, "offsetWidth", { configurable: true, value: 156.8 });
        Object.defineProperty(this, "offsetHeight", { configurable: true, value: 227.36 });
        return new DOMRect(0, CONTAINER_TOP + 4, 156.8, 227.36);
      }
      return new DOMRect(0, CONTAINER_TOP, 1000, 227);
    });

    const route = { from: "Library", to: "Hand", ownerId: 1 } as const;
    const pose = { x: 300, y: 200, w: 120, h: 168, angleDeg: 0 };
    expect(measureDrawHand(1).size).toBe(0);
    expect(drawAnchors(route, 101, pose).layer).toBe("review");

    // A seat that must put cards on the bottom (CR 103.5) is at its own prompt, also not on the board.
    useAnimationStore.getState().setAnimationNewState(buildGameState({
      objects: buildObjectMap(...cards),
      players: buildPlayers([{ id: 0 }, { id: 1, hand: ids }]),
      waiting_for: { ...reviewWaiting, data: { ...reviewWaiting.data, pending: [{
        player: 1, mulligan_count: 1,
        phase: { type: "BottomCards" as const, count: 1, then: { type: "Keep" as const } },
      }] } },
    }));
    expect(measureDrawHand(1).size).toBe(0);
    expect(drawAnchors(route, 101, pose).layer).toBe("review");

    // An ordinary draw (no review prompt) still predicts the board hand and stays on the board.
    useAnimationStore.getState().setAnimationNewState(buildGameState({
      objects: buildObjectMap(...cards),
      players: buildPlayers([{ id: 0 }, { id: 1, hand: ids }]),
    }));
    expect(measureDrawHand(1).size).toBe(7);
    expect(drawAnchors(route, 101, pose).layer).toBe("board");
  });

  it("keeps flying a simultaneous-mulligan redraw into an on-screen review row", () => {
    const ids = [101, 102];
    const cards = ids.map((id) => buildGameObject({
      id, name: id === 101 ? "Dandân" : "Island", owner: 1, zone: "Hand",
    }));
    useAnimationStore.getState().setAnimationNewState(buildGameState({
      objects: buildObjectMap(...cards),
      players: buildPlayers([{ id: 0 }, { id: 1, hand: ids }]),
      waiting_for: {
        type: "MulliganDecision",
        data: {
          pending: [{ player: 1, mulligan_count: 1, phase: { type: "Declare" } }],
          free_first_mulligan: false,
        },
      },
    }));
    usePreferencesStore.setState({ handSort: "none" });
    useUiStore.setState({ handFilter: "none", mobileHandOpen: false });

    const panel = mount({ "data-mulligan-panel": "open" }, null);
    const review = mount({ "data-draw-review-hand": "1" }, { left: 100, top: 200, width: 800, height: 280 }, panel);
    mount({ "data-draw-hand-card": "101" }, { left: 100, top: 200, width: 120, height: 168 }, review);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const row = this.parentElement;
      if (row?.style.position === "absolute" && row.parentElement === panel) {
        const index = [...row.children].indexOf(this);
        return new DOMRect(100 + index * 84, 200, 120, 168);
      }
      return new DOMRect(0, 0, 0, 0);
    });

    const poses = measureDrawHand(1);
    expect(poses.get(101)).toEqual({ x: 160, y: 284, w: 120, h: 168, angleDeg: 0 });
    expect(drawAnchors({ from: "Library", to: "Hand", ownerId: 1 }, 101, poses.get(101)!).layer).toBe("review");
  });

  it("F2: predicts no poses for a BottomCards prompt even while the departing review row is on screen", () => {
    const ids = [101, 102, 103, 104, 105, 106, 107];
    const cards = ids.map((id) => buildGameObject({
      id, name: id === 101 ? "Dandân" : "Island", owner: 1, zone: "Hand",
    }));
    const setWaiting = (phase: MulliganDecisionPhase) =>
      useAnimationStore.getState().setAnimationNewState(buildGameState({
        objects: buildObjectMap(...cards),
        players: buildPlayers([{ id: 0 }, { id: 1, hand: ids }]),
        waiting_for: {
          type: "MulliganDecision",
          data: { pending: [{ player: 1, mulligan_count: 1, phase }], free_first_mulligan: false },
        },
      }));
    usePreferencesStore.setState({ handSort: "none" });
    useUiStore.setState({ handFilter: "none", mobileHandOpen: false });

    const panel = mount({ "data-mulligan-panel": "open" }, null);
    const review = mount({ "data-draw-review-hand": "1" }, { left: 100, top: 200, width: 800, height: 280 }, panel);
    mount({ "data-draw-hand-card": "101" }, { left: 100, top: 200, width: 120, height: 168 }, review);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const row = this.parentElement;
      if (row?.style.position === "absolute" && row.parentElement === panel) {
        const index = [...row.children].indexOf(this);
        return new DOMRect(100 + index * 84, 200, 120, 168);
      }
      return new DOMRect(0, 0, 0, 0);
    });

    const route = { from: "Library", to: "Hand", ownerId: 1 } as const;
    const pose = { x: 300, y: 200, w: 120, h: 168, angleDeg: 0 };
    // A Declare entry still predicts the review row's seven slots.
    setWaiting({ type: "Declare" });
    expect(measureDrawHand(1).size).toBe(7);

    // BottomCards replaces that row; the old row must not supply destinations.
    setWaiting({ type: "BottomCards", count: 7, then: { type: "Keep" } });
    expect(measureDrawHand(1).size).toBe(0);
    expect(drawAnchors(route, 101, pose).layer).toBe("review");
  });

  it("V16-4: the separate rotate and scale properties a slam or knockback sets count too", () => {
    const node = mount({ "data-permanent-card": String(X) }, { left: 110, top: 220, width: 60, height: 80 });
    // happy-dom computes neither property; a browser reports what the slam set.
    const computed: Record<string, string> = { scale: "1.12", rotate: "-8deg" };
    const real = window.getComputedStyle.bind(window);
    vi.spyOn(window, "getComputedStyle").mockImplementation((el) => {
      const style = real(el);
      if (el !== node) return style;
      return new Proxy(style, {
        get: (target, key) =>
          key === "getPropertyValue"
            ? (name: string) => computed[name] ?? target.getPropertyValue(name)
            : Reflect.get(target, key),
      });
    });

    const pose = measureCardPose(node, new DOMRect(10, 20, 500, 500));

    expect(pose.w).toBeCloseTo(60 * 1.12, 6);
    expect(pose.h).toBeCloseTo(80 * 1.12, 6);
    expect(pose.angleDeg).toBeCloseTo(-8, 2);
  });
});

/** An `<img>` in `parent` with a stubbed layout box and `complete` flag. */
function mountImg(parent: HTMLElement, width: number, height: number, complete: boolean) {
  const img = document.createElement("img");
  Object.defineProperty(img, "offsetWidth", { configurable: true, value: width });
  Object.defineProperty(img, "offsetHeight", { configurable: true, value: height });
  Object.defineProperty(img, "complete", { configurable: true, get: () => complete });
  parent.appendChild(img);
  return img;
}

describe("shared pile anchors", () => {
  const share = (derived: GameState["derived"]) =>
    useGameStore.setState({ gameState: buildGameState({ derived }) });

  it("a card owned by a non-holder seat resolves to the holder's pile in every pile selector", () => {
    share({ shared_piles: { library: 0, graveyard: 0 } });
    const gyHolder = mount({ "data-graveyard-pile": "0", "data-grouped-ids": String(X) });
    const gyOwner = mount({ "data-graveyard-pile": "1", "data-grouped-ids": String(X) });
    const libHolder = mount({ "data-library-pile": "0" });
    mount({ "data-library-pile": "1" });
    // Reach-guard: the owner's own-seat pile exists, so only the holder lookup can pick the holder's node.
    expect(document.querySelector('[data-graveyard-pile="1"]')).toBe(gyOwner);

    expect(sourceElement(castFrom("Graveyard"), X)).toBe(gyHolder);
    expect(ownNode({ from: "Stack", to: "Graveyard", ownerId: 1 }, X)).toBe(gyHolder);
    expect(sourceElement(castFrom("Library"), X)).toBe(libHolder);

    gyHolder.setAttribute("data-grouped-ids", "3");
    expect(provisionalNode({ from: "Stack", to: "Graveyard", ownerId: 1 })).toBe(gyHolder);
  });

  it("a per-player format keeps each owner's own pile", () => {
    share({});
    mount({ "data-graveyard-pile": "0", "data-grouped-ids": String(X) });
    const gyOwner = mount({ "data-graveyard-pile": "1", "data-grouped-ids": String(X) });
    mount({ "data-library-pile": "0" });
    const libOwner = mount({ "data-library-pile": "1" });

    expect(sourceElement({ ...castFrom("Graveyard"), ownerId: 1 }, X)).toBe(gyOwner);
    expect(sourceElement({ ...castFrom("Library"), ownerId: 1 }, X)).toBe(libOwner);
    expect(provisionalNode({ from: "Stack", to: "Graveyard", ownerId: 1 })).toBe(gyOwner);
  });
});

describe("surface measurement", () => {
  it.each([
    { transform: "none", width: 63, height: 88, w: 63, h: 88, angleDeg: 0 },
    { transform: "matrix(0, 2, -2, 0, 0, 0)", width: 176, height: 126, w: 126, h: 176, angleDeg: 90 },
  ])("recovers a viewport-only surface under $transform without dropping its impact", ({ transform, width, height, w, h, angleDeg }) => {
    const node = mount({}, null);
    node.style.transform = transform;
    node.getBoundingClientRect = () => new DOMRect(40, 300, width, height);
    const { pose } = measureSurface(node, ORIGIN);
    expect(pose.x).toBe(40 + width / 2);
    expect(pose.y).toBe(300 + height / 2);
    expect(pose.w).toBeCloseTo(w);
    expect(pose.h).toBeCloseTo(h);
    expect(pose.angleDeg).toBeCloseTo(angleDeg);
  });

  it("V3-5f: opacity is the product over the node and its ancestors, and own aims carry it", () => {
    const parent = mount({}, null);
    parent.style.opacity = "0.5";
    const node = mount({ "data-stack-entry": String(X) }, { left: 0, top: 0, width: 63, height: 88 }, parent);
    node.style.opacity = "0.8";

    const surface = measureSurface(node, ORIGIN);
    expect(surface.opacity).toBeCloseTo(0.4, 9);
    expect(surface.pose).toEqual(measureCardPose(node, ORIGIN));

    // An unstyled chain reads 1: happy-dom computes an empty opacity for
    // <body> and <html>, which is the initial value.
    const plain = mount({ "data-permanent-card": String(X) });
    expect(measureSurface(plain, ORIGIN).opacity).toBe(1);

    const own = resolveAim(CAST, X, ORIGIN, null);
    expect(own).toMatchObject({ kind: "own", el: node, faceImagesSettled: false });
    expect(own.kind === "own" && own.opacity).toBeCloseTo(0.4, 9);
    // A provisional aim carries neither field.
    node.removeAttribute("data-stack-entry");
    mount({ "data-stack-entry": "9" });
    const provisional = resolveAim(CAST, X, ORIGIN, null);
    expect(provisional.kind).toBe("provisional");
    expect(provisional).not.toHaveProperty("opacity");
    expect(provisional).not.toHaveProperty("faceImagesSettled");
  });

  it("V3-5g: only face-sized images count towards a settled face", () => {
    const node = mount({}, { left: 0, top: 0, width: 63, height: 88 });

    // (d) No image at all is not settled.
    expect(faceImagesSettled(node)).toBe(false);
    // (a) A pulse <div> beside a complete pip is not settled.
    node.appendChild(document.createElement("div"));
    mountImg(node, 4, 4, true);
    expect(faceImagesSettled(node)).toBe(false);
    // (b) A complete face beside an incomplete pip is settled.
    mountImg(node, 63, 88, true);
    mountImg(node, 4, 4, false);
    expect(faceImagesSettled(node)).toBe(true);
  });

  it("V3-5g: the smallest art-crop face, and several faces", () => {
    // (c) The art-crop geometry: a 58.7 × 44 node with a 44.7 × 24 face.
    const artCrop = mount({}, { left: 0, top: 0, width: 58.7, height: 44 });
    const art = mountImg(artCrop, 44.7, 24, true);
    expect(faceImagesSettled(artCrop)).toBe(true);
    art.remove();
    mountImg(artCrop, 44.7, 24, false);
    expect(faceImagesSettled(artCrop)).toBe(false);

    // (e) Every face must be complete.
    const node = mount({}, { left: 0, top: 0, width: 63, height: 88 });
    mountImg(node, 63, 88, true);
    const second = mountImg(node, 63, 88, false);
    expect(faceImagesSettled(node)).toBe(false);
    second.remove();
    mountImg(node, 63, 88, true);
    expect(faceImagesSettled(node)).toBe(true);
  });
});

describe("hand settle tracker", () => {
  it("is at rest only from the second unchanged sample of the same cards", () => {
    let now = 1000;
    vi.spyOn(performance, "now").mockImplementation(() => now);
    const fan = mount({ "data-draw-hand": "4" });
    const target = mount({ "data-draw-hand-card": "32" }, { left: 10, top: 20, width: 60, height: 84 }, fan);
    const neighbour = mount({ "data-draw-hand-card": "33" }, { left: 70, top: 20, width: 60, height: 84 }, fan);
    const atRest = createHandSettleTracker(4);

    expect(atRest()).toBe(false);
    now += 16;
    expect(atRest()).toBe(true);

    // One pixel of neighbour motion is still motion.
    layOut(neighbour, { left: 71, top: 20, width: 60, height: 84 });
    now += 16;
    expect(atRest()).toBe(false);
    now += 16;
    expect(atRest()).toBe(true);

    // Another card joining the fan changes the set of ids.
    mount({ "data-draw-hand-card": "34" }, { left: 130, top: 20, width: 60, height: 84 }, fan);
    now += 16;
    expect(atRest()).toBe(false);
    now += 16;
    expect(atRest()).toBe(true);

    // A size change counts as motion too.
    layOut(target, { left: 10, top: 20, width: 60.5, height: 84 });
    now += 16;
    expect(atRest()).toBe(false);
  });

  it("answers within 4 ms from the last real sample without resampling", () => {
    let now = 500;
    vi.spyOn(performance, "now").mockImplementation(() => now);
    const fan = mount({ "data-draw-hand": "4" });
    const card = mount({ "data-draw-hand-card": "32" }, { left: 10, top: 20, width: 60, height: 84 }, fan);
    const atRest = createHandSettleTracker(4);

    expect(atRest()).toBe(false);
    now += 16;
    expect(atRest()).toBe(true);

    // Same frame: a moved card is not resampled and the cached answer holds.
    layOut(card, { left: 40, top: 20, width: 60, height: 84 });
    now += 3;
    expect(atRest()).toBe(true);
    // At 4 ms the move is seen.
    now += 1;
    expect(atRest()).toBe(false);
  });

  it("samples an opponent's card-back row when the owner has no local fan", () => {
    let now = 900;
    vi.spyOn(performance, "now").mockImplementation(() => now);
    const row = mount({ "data-opponent-hand": "7" });
    mount({ "data-opponent-hand-card": "50" }, { left: 10, top: 5, width: 40, height: 56 }, row);
    const moving = mount({ "data-opponent-hand-card": "51" }, { left: 52, top: 5, width: 40, height: 56 }, row);
    const atRest = createHandSettleTracker(7);

    expect(atRest()).toBe(false);
    now += 16;
    expect(atRest()).toBe(true);
    layOut(moving, { left: 54, top: 5, width: 40, height: 56 });
    now += 16;
    expect(atRest()).toBe(false);
  });

  it("reads the review row, not the fan behind it, while a mulligan prompt is open", () => {
    let now = 700;
    vi.spyOn(performance, "now").mockImplementation(() => now);
    const panel = mount({ "data-mulligan-panel": "open" }, null);
    const review = mount({ "data-draw-review-hand": "4" }, { left: 100, top: 200, width: 800, height: 280 }, panel);
    const card = mount({ "data-draw-hand-card": "32" }, { left: 100, top: 200, width: 120, height: 168 }, review);
    const fan = mount({ "data-draw-hand": "4" });
    mount({ "data-draw-hand-card": "32" }, { left: 0, top: 700, width: 60, height: 84 }, fan);
    const atRest = createHandSettleTracker(4);

    expect(atRest()).toBe(false);
    now += 16;
    expect(atRest()).toBe(true);
    layOut(card, { left: 101, top: 200, width: 120, height: 168 });
    now += 16;
    expect(atRest()).toBe(false);
  });
});

describe("draw hand raise", () => {
  it("reads the hand's raise from the container attribute", () => {
    const hand = mount({ "data-player-hand": "", "data-draw-hand": "4" });

    expect(drawHandRaise(4)).toBe(0);
    hand.setAttribute("data-hand-raised", "");
    expect(drawHandRaise(4)).toBe(-SLIM_HAND_RAISE_PX);
    hand.removeAttribute("data-hand-raised");
    expect(drawHandRaise(4)).toBe(0);
    expect(drawHandRaise(5)).toBe(0);
  });

  it("follows a raise change smoothly: live first value, monotonic, no overshoot, within 5% after ~300 ms", () => {
    let now = 1000;
    vi.spyOn(performance, "now").mockImplementation(() => now);
    const hand = mount({ "data-player-hand": "", "data-draw-hand": "4" });
    hand.setAttribute("data-hand-raised", "");
    const follow = createDrawRaiseFollower(4);

    expect(follow()).toBe(-SLIM_HAND_RAISE_PX);

    hand.removeAttribute("data-hand-raised");
    let previous = -SLIM_HAND_RAISE_PX;
    let elapsed = 0;
    while (elapsed < 300) {
      now += 16;
      elapsed += 16;
      const value = follow();
      // Moves toward 0 (upward), never jumps there and never overshoots past it.
      expect(value).toBeGreaterThan(previous);
      expect(value).toBeLessThanOrEqual(0);
      previous = value;
    }
    expect(elapsed).toBeGreaterThanOrEqual(300);
    expect(Math.abs(previous - 0)).toBeLessThanOrEqual(SLIM_HAND_RAISE_PX * 0.05);

    hand.setAttribute("data-hand-raised", "");
    while (elapsed < 604) {
      now += 16;
      elapsed += 16;
      const value = follow();
      // The reverse direction is symmetric: toward -SLIM_HAND_RAISE_PX without passing it.
      expect(value).toBeLessThan(previous);
      expect(value).toBeGreaterThanOrEqual(-SLIM_HAND_RAISE_PX);
      previous = value;
    }
    expect(Math.abs(previous + SLIM_HAND_RAISE_PX)).toBeLessThanOrEqual(SLIM_HAND_RAISE_PX * 0.05);
  });

  it("shifts a provisional draw aim's y by the raise", () => {
    const route = { from: "Library", to: "Hand", ownerId: 0 } as const;
    const origin = new DOMRect(10, 20, 1000, 800);
    const to = { x: 300, y: 200, w: 120, h: 168, angleDeg: 15 };

    expect(resolveDrawAim(route, 32, origin, false, to, undefined, -SLIM_HAND_RAISE_PX)).toEqual({
      kind: "provisional",
      el: null,
      pose: { ...to, x: to.x - origin.left, y: to.y - SLIM_HAND_RAISE_PX - origin.top },
    });
    // The default raise is zero, so a caller that passes none aims at the predicted pose.
    expect(resolveDrawAim(route, 32, origin, false, to)).toEqual({
      kind: "provisional",
      el: null,
      pose: { ...to, x: to.x - origin.left, y: to.y - origin.top },
    });
  });
});
