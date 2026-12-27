import { act, cleanup, fireEvent, render, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreviewDismiss } from "../../../hooks/usePreviewDismiss.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { handHoldPatchGeometry } from "../handFanPresentation.ts";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

const CARD_WIDTH = 137;
const LAYER_WIDTH = 60;
const BAR_TOP = 700;

const HAND_IDS = Array.from({ length: 15 }, (_, index) => 400 + index);

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return {
    bottom: top + height,
    height,
    left,
    right: left + width,
    top,
    width,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

function setFifteenCardHand() {
  const cards = HAND_IDS.map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
  const state = gameStateFactory
    .withPlayers({ id: 0, hand: HAND_IDS })
    .withObjects(...cards)
    .activePlayer(0)
    .inPhase("PreCombatMain")
    .priority(0)
    .build();
  useGameStore.setState({
    gameMode: "local",
    gameState: state,
    waitingFor: state.waiting_for,
    spellCosts: {},
    legalActions: [],
    legalActionsByObject: {},
  });
}

function appendBar() {
  const bar = document.createElement("div");
  bar.setAttribute("data-player-bar-layout", "");
  bar.getBoundingClientRect = () => rect(0, BAR_TOP, 1500, 200);
  document.body.append(bar);
  return bar;
}

const TEST_WIDTH = Object.getOwnPropertyDescriptor(window, "innerWidth")!;

afterEach(() => {
  cleanup();
  Object.defineProperty(window, "innerWidth", TEST_WIDTH);
  vi.useRealTimers();
  vi.restoreAllMocks();
  document.querySelectorAll("[data-player-bar-layout]").forEach((node) => node.remove());
  useGameStore.setState({
    gameMode: null,
    gameState: null,
    waitingFor: null,
    spellCosts: {},
    legalActions: [],
    legalActionsByObject: {},
  });
  useUiStore.getState().dismissPreview();
});

describe("PlayerHand slim hold patch", () => {
  // The test DOM's hit test always finds nothing, which a hover rest reads as a miss. Without one it
  // takes the card to be there.
  beforeEach(() => {
    Object.defineProperty(document, "elementFromPoint", { configurable: true, writable: true, value: undefined });
  });
  afterEach(() => {
    Reflect.deleteProperty(document, "elementFromPoint");
  });

  it("keeps a low-hovered end card through jitter and a click, then hands off one strip away", () => {
    vi.useFakeTimers();
    setFifteenCardHand();
    appendBar();
    const { container } = render(<PlayerHand slimBar />);
    const layers = Array.from(container.querySelectorAll<HTMLElement>("[data-hand-peek]"));
    expect(layers).toHaveLength(HAND_IDS.length);

    layers.forEach((layer, index) => {
      layer.getBoundingClientRect = () => rect(100 + index * LAYER_WIDTH, 300, LAYER_WIDTH, 400);
      const card = layer.querySelector<HTMLElement>("[data-hand-card]")!;
      Object.defineProperty(card, "offsetWidth", { configurable: true, value: CARD_WIDTH });
      // 137 - 77 = 60, the layer width: one visible strip is one layer step.
      card.style.marginLeft = "-77px";
      // jsdom lays nothing out: the card sits where its fan margin puts it.
      Object.defineProperty(card, "offsetLeft", { configurable: true, value: -77 });
    });

    const end = layers[14];
    const point = { x: 100 + 14 * LAYER_WIDTH + LAYER_WIDTH / 2, y: BAR_TOP - 10 };
    fireEvent.pointerEnter(end, { pointerType: "mouse", buttons: 0, clientX: point.x, clientY: point.y });
    act(() => vi.advanceTimersByTime(40));

    expect(end).toHaveAttribute("data-hand-peek", "active");
    const patch = end.querySelector<HTMLElement>("[data-hand-hold-patch]");
    expect(patch).not.toBeNull();
    // The end card has no card after it, so its whole card is exposed: the
    // patch is anchored at its own offset and covers the full card, not a
    // pointer-centred strip that reaches past it.
    const width = Number.parseFloat(patch!.style.width);
    expect(Number.parseFloat(patch!.style.left)).toBe(-77);
    expect(width).toBe(CARD_WIDTH);

    // One CSS pixel of jitter is still on the patch: the card stays lifted.
    fireEvent.pointerMove(patch!, { pointerType: "mouse", buttons: 0, clientX: point.x + 1, clientY: point.y });
    expect(end).toHaveAttribute("data-hand-peek", "active");
    expect(end.querySelector("[data-hand-hold-patch]")).not.toBeNull();

    // A click low on the card (on the patch, not the face) is the card's click.
    fireEvent.click(patch!);
    const endCard = end.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[14]}"]`)!;
    expect(endCard.querySelector(".hand-fan-glow")).not.toBeNull();

    // One strip to the left is the neighbour, whose own hover takes over.
    fireEvent.pointerLeave(end, { pointerType: "mouse" });
    const neighbour = layers[13];
    fireEvent.pointerEnter(neighbour, {
      pointerType: "mouse",
      buttons: 0,
      clientX: point.x - width,
      clientY: point.y,
    });
    act(() => vi.advanceTimersByTime(40));

    expect(neighbour).toHaveAttribute("data-hand-peek", "active");
    expect(end.querySelector("[data-hand-hold-patch]")).toBeNull();
  });

  it("keeps a finger's held card when a mouse presses the companion's hold patch", () => {
    vi.useFakeTimers();
    setFifteenCardHand();
    appendBar();
    const state = useGameStore.getState().gameState!;
    state.players[0].companion = { card: { card: { name: "Lurrus" }, count: 1 }, used: false };
    const { container } = render(<PlayerHand slimBar />);
    const companion = container.querySelector<HTMLElement>("[data-companion-fan-card]")!;
    const layer = companion.closest<HTMLElement>("[data-hand-peek]")!;
    layer.getBoundingClientRect = () => rect(1100, 300, LAYER_WIDTH, 400);
    Object.defineProperty(companion, "offsetWidth", { configurable: true, value: CARD_WIDTH });
    fireEvent.pointerEnter(layer, { pointerType: "mouse", buttons: 0, clientX: 1130, clientY: BAR_TOP - 10 });
    act(() => vi.advanceTimersByTime(40));
    const patch = layer.querySelector<HTMLElement>("[data-hand-hold-patch]")!;
    expect(patch).not.toBeNull();

    act(() => {
      useUiStore.getState().beginTouchHold(HAND_IDS[0]);
      useUiStore.getState().inspectObjectSticky(HAND_IDS[0], undefined, "cursor", undefined, "playerHand");
    });
    const probe = document.elementFromPoint;
    document.elementFromPoint = () => patch;
    renderHook(() => usePreviewDismiss());
    act(() => vi.advanceTimersByTime(1));
    fireEvent.pointerDown(patch, { pointerType: "mouse", button: 0, clientX: 1130, clientY: BAR_TOP - 10 });
    document.elementFromPoint = probe;

    expect(useUiStore.getState().inspectedObjectId).toBe(HAND_IDS[0]);
  });

  it("holds the pressed spot at once, before the pointer has rested", () => {
    vi.useFakeTimers();
    setFifteenCardHand();
    appendBar();
    const { container } = render(<PlayerHand slimBar />);
    const layer = container.querySelectorAll<HTMLElement>("[data-hand-peek]")[14];
    layer.getBoundingClientRect = () => rect(940, 300, LAYER_WIDTH, 400);
    const card = layer.querySelector<HTMLElement>("[data-hand-card]")!;
    Object.defineProperty(card, "offsetWidth", { configurable: true, value: CARD_WIDTH });

    fireEvent.pointerDown(card, { pointerType: "mouse", button: 0, clientX: 970, clientY: BAR_TOP - 10 });
    expect(layer.querySelector("[data-hand-hold-patch]")).not.toBeNull();

    fireEvent.pointerLeave(layer, { pointerType: "mouse" });
    expect(layer.querySelector("[data-hand-hold-patch]")).toBeNull();
  });

  it("does not take the mouse hover a lifted finger synthesizes for a hover", () => {
    vi.useFakeTimers();
    setFifteenCardHand();
    appendBar();
    const { container } = render(<PlayerHand slimBar />);
    const layer = container.querySelectorAll<HTMLElement>("[data-hand-peek]")[14];
    const card = layer.querySelector<HTMLElement>("[data-hand-card]")!;

    // A browser follows a finger's lift with a mouseenter no mouse sent.
    fireEvent.pointerDown(card, { pointerType: "touch", button: 0, clientX: 970, clientY: BAR_TOP - 10 });
    fireEvent.pointerUp(card, { pointerType: "touch", button: 0 });
    fireEvent.mouseEnter(layer);
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    // A real mouse afterwards hovers as before.
    fireEvent.pointerEnter(layer, { pointerType: "mouse", buttons: 0, clientX: 970, clientY: BAR_TOP - 10 });
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND_IDS[14]);
  });

  it("ends a finger hold when a short window crosses into the phone layout", () => {
    vi.useFakeTimers();
    const resize = (to: number) => act(() => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: to });
      window.dispatchEvent(new Event("resize"));
    });
    resize(1100);
    setFifteenCardHand();
    const { container } = render(<PlayerHand />);
    const card = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[14]}"]`)!;

    fireEvent.pointerDown(card, { pointerType: "touch", button: 0, isPrimary: true, pointerId: 1, clientX: 970, clientY: 400 });
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().touchHoldObjectId).toBe(HAND_IDS[14]);

    resize(1000);
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    const phoneCard = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[14]}"]`)!;
    const finger = { pointerType: "touch", button: 0, isPrimary: true, pointerId: 1 };
    fireEvent.pointerUp(phoneCard, finger);
    // An old compatibility click can arrive after the next press begins.
    fireEvent.pointerDown(phoneCard, finger);
    fireEvent.click(phoneCard, { detail: 1 });
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    fireEvent.pointerUp(phoneCard, finger);
    fireEvent.click(phoneCard, { detail: 1 });
    expect(useUiStore.getState().mobileHandOpen).toBe(true);
    useUiStore.getState().setMobileHandOpen(false);
  });

  it("opens the drawer on a fresh mouse click after a cancelled tablet hold", () => {
    vi.useFakeTimers();
    const resize = (to: number) => act(() => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: to });
      window.dispatchEvent(new Event("resize"));
    });
    resize(1100);
    setFifteenCardHand();
    const { container } = render(<PlayerHand />);
    const card = () => container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[14]}"]`)!;
    const mouse = { pointerType: "mouse", button: 0, isPrimary: true, pointerId: 1 };
    fireEvent.pointerDown(card(), mouse);
    act(() => vi.advanceTimersByTime(1000));
    resize(1000);
    fireEvent.pointerCancel(card(), mouse);
    fireEvent.pointerDown(card(), mouse);
    fireEvent.pointerUp(card(), mouse);
    fireEvent.click(card(), { detail: 1 });
    expect(useUiStore.getState().mobileHandOpen).toBe(true);
    useUiStore.getState().setMobileHandOpen(false);
  });

  it("opens no hold from a press still waiting when the layout flips", () => {
    vi.useFakeTimers();
    const resize = (to: number) => act(() => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: to });
      window.dispatchEvent(new Event("resize"));
    });
    resize(1100);
    setFifteenCardHand();
    const { container } = render(<PlayerHand />);
    const card = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[14]}"]`)!;

    fireEvent.pointerDown(card, { pointerType: "touch", button: 0, isPrimary: true, pointerId: 1, clientX: 970, clientY: 400 });
    act(() => vi.advanceTimersByTime(250));
    resize(1000);
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
  });

  it("keeps another card's hold when an earlier finger lifts", () => {
    vi.useFakeTimers();
    setFifteenCardHand();
    const { container } = render(<PlayerHand />);
    const card = (index: number) =>
      container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[index]}"]`)!;
    const finger = { pointerType: "touch", button: 0, isPrimary: true, pointerId: 1, clientX: 100, clientY: 400 };
    const pen = { ...finger, pointerType: "pen", pointerId: 2 };

    fireEvent.pointerDown(card(3), finger);
    act(() => vi.advanceTimersByTime(1000));
    fireEvent.pointerDown(card(9), pen);
    act(() => vi.advanceTimersByTime(1000));
    fireEvent.pointerUp(card(3), finger);
    expect(useUiStore.getState().touchHoldObjectId).toBe(HAND_IDS[9]);

    fireEvent.pointerUp(card(9), pen);
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
  });

  it("keeps a preview opened on another card when the finger lifts", () => {
    vi.useFakeTimers();
    setFifteenCardHand();
    const { container } = render(<PlayerHand />);
    const card = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[3]}"]`)!;
    const finger = { pointerType: "touch", button: 0, isPrimary: true, pointerId: 1, clientX: 100, clientY: 400 };

    fireEvent.pointerDown(card, finger);
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().touchHoldObjectId).toBe(HAND_IDS[3]);
    expect(useUiStore.getState().deliberateInspection?.id).toBe(HAND_IDS[3]);
    // A mouse moved over another card since: its preview replaced the held one.
    act(() => useUiStore.getState().inspectObject(HAND_IDS[9], undefined, "immediate"));
    fireEvent.pointerUp(card, finger);

    expect(useUiStore.getState().inspectedObjectId).toBe(HAND_IDS[9]);
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    // Nothing is left for a refused play to restore.
    expect(useUiStore.getState().deliberateInspection).toBeNull();
  });

  it.each([
    { name: "still showing", replaced: false },
    { name: "behind a hover", replaced: true },
  ])("keeps a newer request for the held card, $name, when the finger lifts", ({ replaced }) => {
    vi.useFakeTimers();
    setFifteenCardHand();
    const { container } = render(<PlayerHand />);
    const card = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[3]}"]`)!;
    const finger = { pointerType: "touch", button: 0, isPrimary: true, pointerId: 1, clientX: 100, clientY: 400 };

    fireEvent.pointerDown(card, finger);
    act(() => vi.advanceTimersByTime(1000));
    // Asked for again by hand while the finger is down (a log link, say).
    act(() => useUiStore.getState().inspectObjectSticky(HAND_IDS[3]));
    if (replaced) act(() => useUiStore.getState().inspectObject(HAND_IDS[9], undefined, "immediate"));
    fireEvent.pointerUp(card, finger);

    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    expect(useUiStore.getState().deliberateInspection?.id).toBe(HAND_IDS[3]);
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND_IDS[replaced ? 9 : 3]);
  });

  it("hovers again on the first mouse move where the mouseenter beat it", () => {
    vi.useFakeTimers();
    setFifteenCardHand();
    const { container } = render(<PlayerHand />);
    const card = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_IDS[14]}"]`)!;

    fireEvent.pointerDown(card, { pointerType: "touch", button: 0, clientX: 970, clientY: 650 });
    fireEvent.pointerUp(card, { pointerType: "touch", button: 0 });
    fireEvent.pointerMove(card, { pointerType: "mouse", buttons: 0, clientX: 971, clientY: 650 });
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(HAND_IDS[14]);
  });
});

describe("handHoldPatchGeometry", () => {
  it.each([
    { name: "a strip under its neighbour", from: 100, to: 163, at: 120 },
    { name: "the pointer on its first pixel", from: 100, to: 163, at: 100 },
    { name: "the pointer on its last pixel", from: 100, to: 163, at: 163 },
    { name: "a card shown whole", from: 100, to: 100 + CARD_WIDTH - 1, at: 130 },
  ])("finds the painted edges to the pixel, in few hit tests: $name", ({ from, to, at }) => {
    appendBar();
    const layer = document.createElement("div");
    layer.getBoundingClientRect = () => rect(100, 300, LAYER_WIDTH, 400);
    const card = document.createElement("div");
    card.getBoundingClientRect = () => rect(100, 580, CARD_WIDTH, 190);
    Object.defineProperty(card, "offsetWidth", { value: CARD_WIDTH });
    const hit = vi.spyOn(document, "elementFromPoint").mockImplementation((x) => x >= from && x <= to ? card : null);
    try {
      const patch = handHoldPatchGeometry(layer, { x: at, y: 600 }, card)!;
      const xs = String(patch.clipPath).slice("polygon(".length, -1).split(", ").map((pair) => 100 + Number(patch.left) + Number.parseFloat(pair));
      // The last two corners of the seam, below the few pixels kept for the pointer.
      expect(xs[5]).toBe(from);
      expect(xs[4]).toBe(to + 1);
      // Each one makes the browser lay the page out, inside the first frame of the lift.
      expect(hit.mock.calls.length).toBeLessThan(100);
    } finally {
      hit.mockRestore();
    }
  });

  it("ignores a leaving card when looking for a neighbour's edge on the row", () => {
    appendBar();
    const layer = document.createElement("div");
    layer.getBoundingClientRect = () => rect(100, 300, LAYER_WIDTH, 400);
    const card = document.createElement("div");
    card.getBoundingClientRect = () => rect(100, 580, CARD_WIDTH, 190);
    Object.defineProperty(card, "offsetWidth", { value: CARD_WIDTH });
    const hit = vi.spyOn(document, "elementFromPoint").mockImplementation((x) => x >= 100 && x < 100 + CARD_WIDTH ? card : null);
    try {
      handHoldPatchGeometry(layer, { x: 120, y: 600 }, card);
      const alone = hit.mock.calls.length;
      hit.mockClear();
      // Its box still has an edge on the pointer's row, but it is fading out.
      const leaving = document.createElement("div");
      leaving.setAttribute("inert", "");
      const neighbour = document.createElement("div");
      neighbour.dataset.handCard = "";
      neighbour.getBoundingClientRect = () => rect(500, 600, CARD_WIDTH, 190);
      leaving.append(neighbour);
      document.body.append(leaving);
      try {
        handHoldPatchGeometry(layer, { x: 120, y: 600 }, card);
        expect(hit.mock.calls.length).toBeLessThanOrEqual(alone);
      } finally {
        leaving.remove();
      }
    } finally {
      hit.mockRestore();
    }
  });

  it("stops at something that covers the middle of the card's row", () => {
    appendBar();
    const layer = document.createElement("div");
    layer.getBoundingClientRect = () => rect(100, 300, LAYER_WIDTH, 400);
    const card = document.createElement("div");
    card.getBoundingClientRect = () => rect(100, 580, CARD_WIDTH, 190);
    Object.defineProperty(card, "offsetWidth", { value: CARD_WIDTH });
    const hit = vi.spyOn(document, "elementFromPoint").mockImplementation((x) =>
      x >= 100 && x < 100 + CARD_WIDTH && !(x >= 143 && x < 150) ? card : null);
    try {
      const patch = handHoldPatchGeometry(layer, { x: 120, y: 600 }, card)!;
      expect(100 + Number(patch.left) + Number(patch.width)).toBe(143);
    } finally {
      hit.mockRestore();
    }
  });

  // From 120, a coarse search looks at 140 and 144.
  it.each([
    ["a neighbour's tilted corner", 142, 1], ["a neighbour's tilted corner", 142, 2], ["a neighbour's tilted corner", 141, 1],
    ["a neighbour's tilted corner", 141, 3], ["a neighbour's tilted corner", 97, 1], ["a neighbour's tilted corner", 97, 2],
    ["a neighbour's badge", 142, 1], ["a neighbour's badge", 97, 2],
    ["another card's hold patch", 142, 1], ["another card's hold patch", 142, 2], ["another card's hold patch", 97, 1],
  ])("stops at %s that covers x = %s, %s px wide", (what, from, width) => {
    appendBar();
    const layer = document.createElement("div");
    layer.getBoundingClientRect = () => rect(80, 300, LAYER_WIDTH, 400);
    const card = document.createElement("div");
    card.getBoundingClientRect = () => rect(80, 580, CARD_WIDTH, 190);
    Object.defineProperty(card, "offsetWidth", { value: CARD_WIDTH });
    // Its tip reaches half a pixel into the pointer's row. A patch says nothing by its box.
    const tip = rect(from - 20, 599.5, CARD_WIDTH, 190);
    const away = rect(from - 20, 620, CARD_WIDTH, 170);
    const neighbour = document.createElement("div");
    neighbour.dataset.handCard = "";
    neighbour.getBoundingClientRect = () => what === "a neighbour's tilted corner" ? tip : away;
    if (what !== "a neighbour's tilted corner") {
      const part = document.createElement("span");
      if (what === "a neighbour's badge") part.dataset.fanBadge = "";
      else part.dataset.handHoldPatch = "";
      part.getBoundingClientRect = () => what === "a neighbour's badge" ? tip : away;
      neighbour.append(part);
    }
    document.body.append(neighbour);
    // What the strip is when the search cannot miss the cover, on the side the pointer is not.
    const strip = (covered: (x: number) => boolean) => {
      const hit = vi.spyOn(document, "elementFromPoint").mockImplementation((x, y) =>
        x >= 80 && x < 80 + CARD_WIDTH && !(y === 600 && covered(x)) ? card : null);
      const patch = handHoldPatchGeometry(layer, { x: 120, y: 600 }, card)!;
      hit.mockRestore();
      return patch;
    };
    const end = from + width - 1;
    try {
      const expected = strip(from > 120 ? (x) => x >= from : (x) => x <= end);
      expect(expected).not.toEqual(strip(() => false));
      expect(strip((x) => x >= from && x <= end)).toEqual(expected);
    } finally {
      neighbour.remove();
    }
  });

  it("keeps the hover point inside the patch when the projected seam crosses the tilted tip", () => {
    appendBar();
    const layer = document.createElement("div");
    layer.getBoundingClientRect = () => rect(100, 300, LAYER_WIDTH, 400);
    const card = document.createElement("div");
    card.getBoundingClientRect = () => rect(100, 580, CARD_WIDTH, 190);
    Object.defineProperty(card, "offsetWidth", { value: CARD_WIDTH });
    // A narrow exposed tip above the neighbour. Lower down, only the
    // left strip remains visible and its seam projects left of the tip.
    const hit = vi.spyOn(document, "elementFromPoint").mockImplementation((x, y) =>
      (y < 590 ? x >= 225 && x <= 241 : x >= 100 && x <= 180) ? card : null,
    );
    try {
      const point = { x: 238, y: 584 };
      const patch = handHoldPatchGeometry(layer, point, card)!;
      // Test the painted polygon, not just its bounding rectangle. Count
      // intersections of a ray to the right with each non-horizontal edge.
      const vertices = String(patch.clipPath).slice("polygon(".length, -1).split(", ").map((pair) => {
        const [x, y] = pair.split(" ").map(Number.parseFloat);
        return { x: 100 + Number(patch.left) + x, y: 300 + Number(patch.top) + y };
      });
      const inside = (x: number, y: number) => vertices.filter((a, i) => {
        const b = vertices[(i + 1) % vertices.length];
        if ((a.y > y) === (b.y > y)) return false;
        return x < a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y);
      }).length % 2 === 1;
      expect(inside(point.x, point.y)).toBe(true);
      expect(inside(185, 680)).toBe(false);
    } finally {
      hit.mockRestore();
    }
  });

  it.each([
    { name: "a resting card, which the bar cuts off", cardBottom: 900, floor: BAR_TOP },
    { name: "a raised card, over its neighbours' strips", cardBottom: 660, floor: 660 },
  ])("ends the patch at the card or the bar: $name", ({ cardBottom, floor }) => {
    appendBar();
    const layer = document.createElement("div");
    layer.getBoundingClientRect = () => rect(100, 300, LAYER_WIDTH, 400);
    const card = document.createElement("div");
    card.getBoundingClientRect = () => rect(100, cardBottom - 190, CARD_WIDTH, 190);
    Object.defineProperty(card, "offsetWidth", { value: CARD_WIDTH });

    const patch = handHoldPatchGeometry(layer, { x: 120, y: 600 }, card)!;

    expect(300 + (patch.top as number) + (patch.height as number)).toBe(floor);
  });
});
