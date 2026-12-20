import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const screenShake = vi.hoisted(() => ({ apply: vi.fn() }));
vi.mock("../../../components/animation/ScreenShake.tsx", () => ({
  applyScreenShake: screenShake.apply,
}));

import { audioManager } from "../../../audio/AudioManager.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { applyCardSlam, cancelCardSlams, swingSprite } from "../../../components/animation/CardSlamAnimation.tsx";
import { COMBAT_STRIKE_BANDS } from "../../combatStrike.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { presentEffect } from "../../choreography/index.ts";
import { stepLandings } from "../../stepLandings.ts";
import type { StepEffect } from "../../types.ts";
import { createCardVfxPresenter } from "../cardVfx.ts";
import { createClassicPresenter } from "../classic.ts";

function presenter(reduceMotion: boolean | null = false, board?: DOMRect) {
  const container = document.createElement("div");
  if (board) container.getBoundingClientRect = () => board;
  document.body.appendChild(container);
  return createClassicPresenter({
    containerRef: { current: container },
    particleRef: { current: null },
    pace: 1,
    vfxQuality: "full",
    reduceMotion,
    getPosition: () => undefined,
    setFloats: () => {},
    setDeathClones: () => {},
    setReveals: () => {},
    setCastArcs: () => {},
    setMillReveals: () => {},
    spawnHandDraw: () => {},
    spawnQuietRemoval: () => {},
    setRippleReveals: () => {},
    setMeldForges: () => {},
    setVignette: () => {},
    addPendingDeath: () => {},
    scheduleStepTimeout: () => {},
  });
}

/** A node with a fixed box, laid out as the browser would report it. */
function nodeAt(
  attribute: string,
  value: string,
  left: number,
  top: number,
  width = 40,
  height = 60,
): HTMLElement {
  const element = document.createElement("div");
  element.setAttribute(attribute, value);
  element.getBoundingClientRect = () => new DOMRect(left, top, width, height);
  // `cardAnchors` only accepts a laid-out surface.
  Object.defineProperty(element, "offsetWidth", { configurable: true, value: width });
  Object.defineProperty(element, "offsetHeight", { configurable: true, value: height });
  Object.defineProperty(element, "clientWidth", { configurable: true, value: width });
  Object.defineProperty(element, "clientHeight", { configurable: true, value: height });
  document.body.appendChild(element);
  return element;
}

beforeEach(() => {
  screenShake.apply.mockClear();
  vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
});

afterEach(() => {
  document.body.replaceChildren();
  currentSnapshot.clear();
  vi.restoreAllMocks();
});

describe("combat on a focused board", () => {
  afterEach(() => useGameStore.getState().reset());

  it("aims at the battlefield summary ahead of the seat and ignores other zones", () => {
    const walker = buildGameObject({ id: 200, controller: 1, zone: "Battlefield" });
    useGameStore.setState({ gameState: buildGameState({ objects: { 200: walker } }) });
    nodeAt("data-player-hud", "1", 528, 104, 256, 58);
    for (const zone of ["hand-card", "stack-entry", "graveyard-pile"]) {
      const pile = nodeAt(`data-${zone}`, "1", 20, 50);
      pile.dataset.groupedIds = "200";
      pile.dataset.objectId = "200";
    }
    const summary = nodeAt("data-zone-summary", "", 200, 300);
    const button = document.createElement("button");
    button.dataset.groupedIds = "199 200";
    button.getBoundingClientRect = () => new DOMRect(220, 320, 60, 40);
    Object.defineProperty(button, "offsetWidth", { value: 60 });
    summary.append(button);
    const classic = presenter();
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 250, y: 340 });
    expect(classic.cardElement(200, true)).toBeNull();
    summary.remove();
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 532, y: 133 });
  });

  it("clips combat to the creature grid before falling back to the controller", () => {
    const creature = buildGameObject({ id: 200, controller: 1, zone: "Battlefield" });
    useGameStore.setState({ gameState: buildGameState({ objects: { 200: creature } }) });
    nodeAt("data-player-hud", "1", 528, 104, 256, 58);
    const grid = nodeAt("data-card-swing-clip", "", 200, 200, 300, 100);
    const card = nodeAt("data-permanent-card", "200", 210, 280, 80, 80);
    grid.append(card);
    const classic = presenter();
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 250, y: 290 });
    card.getBoundingClientRect = () => new DOMRect(210, 320, 80, 80);
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 532, y: 133 });
    expect(classic.cardElement(200, true)).toBeNull();
  });

  it("aims at the controller's visible tab when the opponent's card is off screen", () => {
    const creature = buildGameObject({ id: 200, owner: 0, controller: 1, zone: "Battlefield" });
    useGameStore.setState({ gameState: buildGameState({ objects: { 200: creature } }) });
    nodeAt("data-player-hud", "0", 50, 600);
    nodeAt("data-player-hud", "1", 0, 0, 0, 0);
    const tab = nodeAt("data-player-hud", "1", 528, 104, 256, 58);
    const classic = presenter();
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 532, y: 133 });
    expect(classic.playerHudPosition(1)).toEqual({ x: 656, y: 133 });
    const pile = nodeAt("data-permanent-card", "199", 400, 250);
    pile.dataset.groupedIds = "199 200";
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 420, y: 280 });
    pile.remove();
    tab.remove();
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toBeNull();
  });

  it("aims inside the part of a split board's seat tab that its scrollport shows", () => {
    const creature = buildGameObject({ id: 200, owner: 0, controller: 1, zone: "Battlefield" });
    useGameStore.setState({ gameState: buildGameState({ objects: { 200: creature } }) });
    // The seats scroll between two side tracks of one wider board column.
    const seats = nodeAt("data-split-seats", "", 200, 80, 600, 400);
    const tab = nodeAt("data-player-hud", "1", 100, 104, 256, 58);
    seats.append(tab);
    const classic = presenter(false, new DOMRect(0, 0, 1000, 800));

    expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 204, y: 133 });

    // Only 6px of the tab still shows: the aim stays inside that strip.
    tab.getBoundingClientRect = () => new DOMRect(794, 104, 256, 58);
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 797, y: 133 });

    // Scrolled out, its raw box still lies over the column's side track.
    tab.getBoundingClientRect = () => new DOMRect(820, 104, 160, 58);
    expect(classic.damageTargetPosition({ Object: 200 }, true)).toBeNull();
  });

  it("settles a hit on a wholly clipped seat tab with its sound and no impact", () => {
    const creature = buildGameObject({ id: 200, owner: 0, controller: 1, zone: "Battlefield" });
    useGameStore.setState({ gameState: buildGameState({ objects: { 200: creature } }) });
    const seats = nodeAt("data-split-seats", "", 200, 80, 600, 400);
    seats.append(nodeAt("data-player-hud", "1", 820, 104, 160, 58));
    const classic = presenter(false, new DOMRect(0, 0, 1000, 800));
    const impacts = [
      vi.spyOn(classic, "landDamageHit"),
      vi.spyOn(classic, "spawnFloat"),
      vi.spyOn(classic.particles, "slamImpact"),
    ];
    const effect: StepEffect = {
      event: { type: "DamageDealt", data: { source_id: 100, target: { Object: 200 }, amount: 2, is_combat: true } },
      duration: 400,
    };
    const stepEffects = [effect];

    presentEffect(effect, {
      stepEffects, owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
      classic, cardVfx: createCardVfxPresenter(() => null),
    });

    expect(audioManager.playSfx).toHaveBeenCalledExactlyOnceWith("DamageDealt");
    expect(stepLandings(stepEffects).isPending(effect)).toBe(false);
    for (const impact of impacts) expect(impact).not.toHaveBeenCalled();
  });

  it("keeps the return hit at the pile's home while its representative swings", () => {
    const pile = nodeAt("data-permanent-card", "199", 400, 250);
    pile.dataset.groupedIds = "199 200";
    const classic = presenter();
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    try {
      nodeAt("data-permanent-card", "100", 400, 500);
      expect(applyCardSlam(pile, 420, 530, 1, vi.fn(), performance.now(), COMBAT_STRIKE_BANDS.medium)).toBe(true);
      // At fast combat pacing a second blocker's hit starts during the return.
      vi.advanceTimersByTime(510);
      pile.getBoundingClientRect = () => new DOMRect(400, 500, 40, 60);
      expect(classic.damageTargetPosition({ Object: 100 }, true)).toEqual({ x: 420, y: 530 });
      expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 420, y: 280 });
      vi.advanceTimersByTime(500);
      expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 420, y: 530 });
    } finally {
      cancelCardSlams();
      vi.useRealTimers();
    }
  });

  it("follows a stationary target scrolled into and out of the grid after capture", () => {
    const board = nodeAt("data-board-grid", "", 0, 0, 1024, 768);
    const grid = nodeAt("data-card-swing-clip", "", 200, 200, 300, 100);
    board.append(grid);
    const card = nodeAt("data-permanent-card", "200", 210, 240, 80, 80);
    grid.append(card);
    const classic = presenter();
    currentSnapshot.set(200, new DOMRect(210, 320, 80, 80));
    try {
      expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 250, y: 270 });
      expect(classic.cardElement(200, true)).toBe(card);
      expect(applyCardSlam(card, 50, 80, 1, vi.fn(), performance.now())).toBe(true);
      expect(swingSprite(card)?.parentElement).toBe(board);
      expect(classic.damageTargetPosition({ Object: 200 }, true)).toEqual({ x: 250, y: 270 });
      currentSnapshot.set(200, card.getBoundingClientRect());
      card.getBoundingClientRect = () => new DOMRect(210, 320, 80, 80);
      expect(classic.damageTargetPosition({ Object: 200 }, true)).toBeNull();
      expect(classic.cardElement(200, true)).toBeNull();
    } finally {
      cancelCardSlams();
      currentSnapshot.delete(200);
    }
  });
});

describe("screen shake under reduced motion", () => {
  it("leaves the board still for a damage hit", () => {
    presenter(true).landDamageHit({ x: 10, y: 20 }, 9, false);

    expect(screenShake.apply).not.toHaveBeenCalled();
  });

  it("leaves the board still for a forge or flurry shake", () => {
    presenter(true).screenShake("heavy");

    expect(screenShake.apply).not.toHaveBeenCalled();
  });

  it("still shakes when motion is allowed", () => {
    presenter(false).landDamageHit({ x: 10, y: 20 }, 9, false);

    expect(screenShake.apply).toHaveBeenCalledOnce();
  });
});

describe("the rendered stack's position", () => {
  it("uses the object's own entry when it is on the stack", () => {
    nodeAt("data-stack-entry", "9", 700, 100);
    nodeAt("data-stack-pile-scroller", "", 0, 0, 1024, 768);

    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: 720, y: 130 });
  });

  it("uses a collapsed group's entry that lists the object", () => {
    const entry = nodeAt("data-stack-entry", "12", 500, 60);
    entry.setAttribute("data-grouped-ids", "9 12");

    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: 520, y: 90 });
  });

  it("falls back to the rendered stack panel when the entry is gone", () => {
    nodeAt("data-stack-pile-scroller", "", 600, 200);

    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: 620, y: 230 });
  });

  it("aims at the visible peek of a collapsed right-docked stack", () => {
    // The panel slid right by its width minus the peek: only 964..1000 shows,
    // so the entry's slot (976..1096) is not wholly shown.
    const board = new DOMRect(0, 0, 1000, 800);
    nodeAt("data-testid", "stack-panel", 964, 100, 400, 300);
    nodeAt("data-stack-pile-scroller", "", 964, 100, 400, 300);
    const entry = nodeAt("data-stack-entry", "9", 976, 120, 120, 168);

    const position = presenter(false, board).stackPosition(9);

    // Its laid-out centre (1036) is off the board; the peek's visible centre is not.
    expect(entry.getBoundingClientRect().left + entry.getBoundingClientRect().width / 2).toBe(1036);
    expect(position).toEqual({ x: 982, y: 250 });
  });

  it("aims at the visible peek of a collapsed left-docked stack", () => {
    // Slid left: the panel's right edge keeps 64px on the board, the entry none.
    const board = new DOMRect(0, 0, 1000, 800);
    nodeAt("data-testid", "stack-panel", -336, 100, 400, 300);
    nodeAt("data-stack-pile-scroller", "", -336, 100, 400, 300);
    nodeAt("data-stack-entry", "9", -324, 120, 120, 168);

    const position = presenter(false, board).stackPosition(9);

    expect(position).toEqual({ x: 32, y: 250 });
  });

  it("falls back to the visible panel when its entry is scrolled out of the pile", () => {
    const board = new DOMRect(0, 0, 1000, 800);
    nodeAt("data-testid", "stack-panel", 100, 100, 300, 400);
    nodeAt("data-stack-pile-scroller", "", 100, 200, 300, 300);
    // Laid out above the scroller's window, so its rect is not a visible aim.
    nodeAt("data-stack-entry", "9", 120, 0, 120, 168);

    const position = presenter(false, board).stackPosition(9);

    expect(position).toEqual({ x: 250, y: 300 });
  });

  it("keeps the pre-rendered point when the whole stack is off the board", () => {
    const board = new DOMRect(0, 0, 1000, 800);
    nodeAt("data-testid", "stack-panel", -500, 100, 400, 300);
    nodeAt("data-stack-pile-scroller", "", -500, 100, 400, 300);
    nodeAt("data-stack-entry", "9", -488, 120, 120, 168);

    const position = presenter(false, board).stackPosition(9);

    expect(position).toEqual({ x: window.innerWidth * 0.75, y: window.innerHeight * 0.4 });
  });

  it("keeps the pre-rendered point when no stack is on screen", () => {
    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: window.innerWidth * 0.75, y: window.innerHeight * 0.4 });
  });
});
it("places a quiet removal on its own offscreen seat's visible tab, not another player's pile", () => {
  const board = new DOMRect(0, 0, 1024, 768);
  const classic = presenter(false, board);
  nodeAt("data-permanent-card", "7", -250, 24);
  nodeAt("data-graveyard-pile", "1", 300, 24);
  nodeAt("data-player-hud", "4", -250, 100);
  nodeAt("data-player-hud", "4", 800, 300);
  expect(classic.quietRemovalPosition(7, "Battlefield", "graveyard", 4)).toEqual({
    x: 780, y: 274, width: 80, height: 112,
  });
  expect(classic.quietRemovalPosition(7, "Battlefield", "graveyard", 5)).toBeNull();
});

it("aims a clipped source at its visible destination pile when its owner's HUD is not visible", () => {
  const board = new DOMRect(0, 0, 1024, 768);
  const classic = presenter(false, board);
  nodeAt("data-permanent-card", "7", -250, 24);
  nodeAt("data-graveyard-pile", "4", 300, 100, 80, 120);
  expect(classic.quietRemovalPosition(7, "Battlefield", "graveyard", 4)).toEqual({
    x: 300, y: 104, width: 80, height: 112,
  });
});

it("judges a hand card by its lifted face, not by its slot", () => {
  const classic = presenter(false, new DOMRect(0, 0, 1024, 768));
  const slot = nodeAt("data-hand-card", "", 500, 600);
  slot.setAttribute("data-object-id", "7");
  slot.append(nodeAt("data-card-carry", "", 500, 740));
  nodeAt("data-exile-pile", "0", 300, 100, 80, 120);
  expect(classic.quietRemovalPosition(7, "Hand", "exile", 0)).toEqual({
    x: 300, y: 104, width: 80, height: 112,
  });
});

it("anchors the card exiled by Chrome Mox imprint when 40% hangs below the viewport", () => {
  const viewportHeight = window.innerHeight;
  const board = new DOMRect(0, 0, window.innerWidth, viewportHeight - 120);
  const classic = presenter(false, board);
  const card = nodeAt("data-hand-card", "", 100, viewportHeight - 72, 80, 120);
  card.setAttribute("data-object-id", "7");
  nodeAt("data-player-hud", "0", 500, 200);
  nodeAt("data-exile-pile", "0", 300, 100, 80, 120);
  expect(classic.quietRemovalPosition(7, "Hand", "exile", 0)).toEqual({
    x: 100, y: viewportHeight - 72, width: 80, height: 120, angleDeg: 0,
  });
});

it("falls back to the owner HUD when only 20% of a quietly exiled hand card shows", () => {
  const viewportHeight = window.innerHeight;
  const classic = presenter(false, new DOMRect(0, 0, window.innerWidth, viewportHeight));
  const card = nodeAt("data-hand-card", "", 100, viewportHeight - 24, 80, 120);
  card.setAttribute("data-object-id", "7");
  nodeAt("data-player-hud", "0", 500, 200);
  nodeAt("data-exile-pile", "0", 300, 100);
  expect(classic.quietRemovalPosition(7, "Hand", "exile", 0)).toEqual({
    x: 480, y: 174, width: 80, height: 112,
  });
});

it("keeps a Graveyard card clipped by the board on the HUD fallback", () => {
  const classic = presenter(false, new DOMRect(0, 0, 600, window.innerHeight));
  const card = nodeAt("data-zone-fan-card", "Graveyard", 550, 300, 80, 120);
  card.setAttribute("data-object-id", "7");
  nodeAt("data-player-hud", "4", 500, 200);
  nodeAt("data-exile-pile", "4", 300, 100);
  expect(classic.quietRemovalPosition(7, "Graveyard", "exile", 4)).toEqual({
    x: 480, y: 174, width: 80, height: 112,
  });
});

it("uses the seat rather than a permanent clipped inside an otherwise visible board", () => {
  const classic = presenter(false, new DOMRect(0, 0, 1024, 768));
  const scroller = nodeAt("data-opponent-rows-scroller", "", 200, 100, 500, 150);
  const card = nodeAt("data-permanent-card", "7", 300, 300);
  scroller.append(card);
  nodeAt("data-exile-pile", "4", 500, 300);
  nodeAt("data-player-hud", "4", 800, 300);
  expect(classic.quietRemovalPosition(7, "Battlefield", "exile", 4)).toEqual({
    x: 780, y: 274, width: 80, height: 112,
  });
});


describe("combat damage anchors", () => {
  it("aims at the advanced live surface rather than the pre-slide snapshot", () => {
    currentSnapshot.set(9, new DOMRect(0, 0, 40, 60));
    nodeAt("data-permanent-card", "9", 400, 170).setAttribute("data-object-id", "9");
    const classic = presenter();
    expect(classic.damageTargetPosition({ Object: 9 }, false)).toEqual({ x: 20, y: 30 });
    expect(classic.damageTargetPosition({ Object: 9 }, true)).toEqual({ x: 420, y: 200 });
  });

  it.each([0, 1, 2, 3, 7, 11])("uses seat %s's own HUD, including teammates sharing life", (seat) => {
    nodeAt("data-player-hud", String(seat), seat * 80, 100);
    nodeAt("data-player-hud", String(seat + 20), 0, 0);
    expect(presenter().damageTargetPosition({ Player: seat }, true))
      .toEqual({ x: seat * 80 + 20, y: 130 });
  });

  it("lands an attack on the player's life total, not on the middle of their plate", () => {
    const plate = nodeAt("data-player-hud", "0", 200, 700, 600, 60);
    plate.append(nodeAt("data-life-total", "0", 260, 710));
    const classic = presenter();
    expect(classic.damageTargetPosition({ Player: 0 }, true)).toEqual({ x: 280, y: 740 });
    expect(classic.playerHudPosition(0)).toEqual({ x: 500, y: 730 });
  });

  it("falls back to the plate of a player who shows no life total", () => {
    nodeAt("data-player-hud", "2", 0, 0, 0, 0);
    nodeAt("data-player-hud", "2", 600, 100);
    expect(presenter().damageTargetPosition({ Player: 2 }, true)).toEqual({ x: 620, y: 130 });
  });

  it("lands on the edge of the split band for a seat scrolled out of it", () => {
    const band = nodeAt("data-split-seats", "", 100, 50, 600, 300);
    band.append(nodeAt("data-player-hud", "3", 900, 100));
    expect(presenter().damageTargetPosition({ Player: 3 }, true)).toEqual({ x: 700, y: 130 });
  });

  it("plays a life change on a seat tab in the part of it the split band shows", () => {
    const seats = nodeAt("data-split-seats", "", 200, 80, 600, 400);
    seats.append(nodeAt("data-player-hud", "1", 794, 104, 256, 58));
    expect(presenter().playerHudPosition(1)).toEqual({ x: 797, y: 133 });
  });

  it("uses the counted battlefield launcher for a non-rendered member", () => {
    nodeAt("data-grouped-ids", "3 9 12", 500, 170).setAttribute("data-creature-pile-launcher", "");
    expect(presenter().damageTargetPosition({ Object: 9 }, true)).toEqual({ x: 520, y: 200 });
  });
});
