import { act, cleanup, render, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, GameState, ObjectAction } from "../../../adapter/types.ts";
import { PENDING_CAST_HOLD_MIN_WIDTH, pendingCastHoldReach } from "../../../animation/stackAnchor.ts";
import { sleeveAsset } from "../../../services/sleeves.ts";
import { SEAT_COLORS } from "../../../hooks/useSeatColor.ts";
import { stackCornerBadgeGeometry, stackNameTagHitTopPx, stackNameTagLeftPx, stackNameTagMaxWidthStyle, stackNameTagPillOffsetPx } from "../../stack/stackLayout.ts";
import { StackEntry } from "../../stack/StackEntry.tsx";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildStackEntry,
} from "../../../test/factories/gameStateFactory.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { PlayerHand } from "../../hand/PlayerHand.tsx";
import { PendingCastHoldCard } from "../PendingCastHoldCard.tsx";

vi.mock("../ResolvedAnimationImage.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../ResolvedAnimationImage.tsx")>();
  const { createElement } = await import("react");
  return { ...actual, ResolvedAnimationImage: () => createElement("span", { "data-animation-face": "" }) };
});

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false, advanceFailedSource: () => {} }),
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
}));

const X = 7;
const CASTING_BADGE_CLASS = "absolute -right-1 animate-pulse rounded-full bg-cyan-500 px-2 py-0.5 text-[10px] font-bold text-black shadow-md";
const elves = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1);
function pendingState(object: GameObject, overrides: Partial<GameState> = {}): GameState {
  return buildGameState({
    objects: buildObjectMap(object),
    stack: [buildStackEntry({ id: X, source_id: X })],
    waiting_for: buildManaPaymentWaitingFor(),
    has_pending_cast: true,
    pending_cast: buildPendingCast({ object_id: X }),
    derived: {
      stack_entry_details: {
        [X]: { source_name: "Llanowar Elves", kind_label: "Spell", is_pending: true },
      },
    },
    ...overrides,
  });
}

function casterPill(hold: HTMLElement): HTMLElement {
  const caster = within(hold).getByTestId("pending-cast-hold-caster");
  return within(caster).getByTestId("stack-controller-name-pill");
}

function visibleElves(): GameObject {
  return elves.inHand().params({ display_visible_to_viewer: true }).build();
}

function mountBox(attributes: Record<string, string>, rect: () => DOMRect): HTMLElement {
  const el = document.createElement("div");
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  el.getBoundingClientRect = rect;
  document.body.appendChild(el);
  return el;
}

function renderHold(): HTMLElement {
  render(<PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />);
  const hold = document.querySelector<HTMLElement>(`[data-pending-cast-hold="${X}"]`);
  expect(hold).not.toBeNull();
  return hold!;
}

function boxOf(el: HTMLElement) {
  return { left: el.style.left, top: el.style.top, width: el.style.width, height: el.style.height };
}

function outlineOf(el: HTMLElement): string {
  return el.style.outline
    || [el.style.outlineWidth, el.style.outlineStyle, el.style.outlineColor].filter(Boolean).join(" ");
}

function castingBadge(container: HTMLElement): HTMLElement {
  const badge = within(container).queryByText("Casting…");
  expect(badge).not.toBeNull();
  return badge as HTMLElement;
}

function mountClipper(
  container: HTMLElement,
  attributes: Record<string, string>,
  rect: DOMRect,
  overflow: { x: string; y: string },
  size = { width: rect.width, height: rect.height },
): HTMLElement {
  const el = mountBox(attributes, () => rect);
  container.appendChild(el);
  el.style.overflowX = overflow.x;
  el.style.overflowY = overflow.y;
  Object.defineProperties(el, {
    offsetWidth: { value: size.width, configurable: true },
    offsetHeight: { value: size.height, configurable: true },
    clientWidth: { value: size.width, configurable: true },
    clientHeight: { value: size.height, configurable: true },
  });
  return el;
}

const frames = new Map<number, FrameRequestCallback>();
let nextFrameId = 1;
let rafCalls = 0;
const widthDescriptor = Object.getOwnPropertyDescriptor(window, "innerWidth");
const heightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");

function setViewport(width: number, height: number): void {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
}

function mountStage(
  entryRect: DOMRect | (() => DOMRect),
  panelRect = new DOMRect(0, 0, 800, 700),
  scrollerRect = panelRect,
): HTMLElement {
  const panel = mountClipper(document.body, { "data-testid": "stack-panel" }, panelRect, { x: "hidden", y: "hidden" });
  const scroller = mountClipper(panel, { "data-stack-pile-scroller": "" }, scrollerRect, { x: "hidden", y: "auto" });
  const readRect = typeof entryRect === "function" ? entryRect : () => entryRect;
  const entry = mountBox({ "data-stack-entry": String(X) }, readRect);
  scroller.appendChild(entry);
  return entry;
}

function flushFrames(count = 1) {
  for (let i = 0; i < count; i++) {
    const pending = Array.from(frames.entries());
    frames.clear();
    for (const [, callback] of pending) callback(performance.now());
  }
}

beforeEach(() => {
  useGameStore.getState().reset();
  useAnimationStore.setState({ flightVeiledObjectIds: new Set(), flightVeilScopes: new Map() });
  usePreferencesStore.setState({ showOpponentsSleeves: true });
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, playerNames: new Map() });
  setViewport(1024, 768);
  rafCalls = 0;
  vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
    rafCalls += 1;
    const id = nextFrameId;
    nextFrameId += 1;
    frames.set(id, callback);
    return id;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
    frames.delete(id);
  });
});

afterEach(() => {
  cleanup();
  frames.clear();
  nextFrameId = 1;
  rafCalls = 0;
  document.body.innerHTML = "";
  useGameStore.getState().reset();
  useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false, playerNames: new Map() });
  useAnimationStore.setState({ flightVeiledObjectIds: new Set(), flightVeilScopes: new Map() });
  vi.restoreAllMocks();
  if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
  if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
});

function expectInsidePanel(hold: HTMLElement, panel: DOMRect): void {
  const left = parseFloat(hold.style.left);
  const top = parseFloat(hold.style.top);
  const width = parseFloat(hold.style.width);
  const height = parseFloat(hold.style.height);
  const geometry = stackCornerBadgeGeometry(width, height);
  const reach = pendingCastHoldReach(width, height);
  expect(left - reach.left).toBeGreaterThanOrEqual(panel.left - 0.01);
  expect(top - reach.top).toBeGreaterThanOrEqual(panel.top - 0.01);
  expect(left + width + reach.right).toBeLessThanOrEqual(panel.right + 0.01);
  expect(top + height + reach.bottom).toBeLessThanOrEqual(panel.bottom + 0.01);
  expect(top + geometry.top).toBeCloseTo(top - reach.top, 5);
  expect(top + geometry.top + geometry.height).toBeLessThanOrEqual(panel.bottom + 0.01);
}

describe("PendingCastHoldCard", () => {
  it("stands in the pending cast's stack entry wearing the Casting tag instead of an outline", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    const hold = renderHold();
    expect(hold.dataset.pendingCastHoldMode).toBe("in-slot");
    expect(boxOf(hold)).toEqual({ left: "120px", top: "80px", width: "100px", height: "140px" });
    const badge = castingBadge(hold);
    const geometry = stackCornerBadgeGeometry(100, 140);
    expect(badge.className).toBe(CASTING_BADGE_CLASS);
    expect(badge.style.top).toBe(`${geometry.top}px`);
    expect(badge.style.fontSize).toBe(`${geometry.fontSize}px`);
    expect(badge.style.lineHeight).toBe(`${geometry.lineHeight}px`);
    expect(outlineOf(hold)).toBe("");
    expectInsidePanel(hold, new DOMRect(0, 0, 800, 700));
    expect(hold.style.outlineOffset).toBe("");
    expect(hold.style.clipPath).toBe("");
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(true);
  });

  it("draws no held copy and leaves the stack unwrapped when the collapsed tab cannot hold a readable copy", () => {
    setViewport(390, 844);
    mountBox({ "data-testid": "stack-collapsed-tab" }, () => new DOMRect(300, 200, 44, 64));
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    render(<PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />);
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toBeNull();
    expect(document.querySelector('[data-pending-cast-hold-mode="none"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="pending-cast-hold-caster"]')).toBeNull();
    expect(document.querySelector('[data-testid="stack-controller-name-pill"]')).toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(false);
  });

  it("uses the clamped left-edge fallback with no outline or Casting tag when no stack slot can be measured", () => {
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    const hold = renderHold();
    expect(hold.dataset.pendingCastHoldMode).toBe("fallback");
    expect(parseFloat(hold.style.left)).toBeCloseTo(51.2, 2);
    expect(parseFloat(hold.style.top)).toBeCloseTo(291.84, 2);
    expect(boxOf(hold)).toMatchObject({ width: "80px", height: "112px" });
    expect(outlineOf(hold)).toBe("");
    expect(within(hold).queryByText("Casting…")).toBeNull();
    expect(within(hold).queryByTestId("pending-cast-hold-caster")).toBeNull();
    expect(within(hold).queryByTestId("stack-controller-name-pill")).toBeNull();
    expect(hold.style.clipPath).toBe("");
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);
  });

  it("follows its stack entry when the slot moves", () => {
    let rect = new DOMRect(120, 80, 100, 140);
    mountStage(() => rect);
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    const hold = renderHold();
    expect(boxOf(hold)).toEqual({ left: "120px", top: "80px", width: "100px", height: "140px" });

    rect = new DOMRect(320, 180, 100, 140);
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      flushFrames(1);
    });
    expect(boxOf(hold)).toEqual({ left: "320px", top: "180px", width: "100px", height: "140px" });
  });

  it("shrinks an entry taller than the panel's visible box, keeping its aspect and the Casting tag inside", () => {
    const panel = new DOMRect(17, 200, 139, 200);
    mountStage(new DOMRect(17, 279, 139, 194), panel, panel);
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    const hold = renderHold();
    const width = parseFloat(hold.style.width);
    const height = parseFloat(hold.style.height);
    const reach = pendingCastHoldReach(width, height);
    expect(width).toBeCloseTo(panel.width - reach.left - reach.right, 2);
    expect(height).toBeCloseTo(width * 194 / 139, 2);
    expect(width / height).toBeCloseTo(139 / 194, 3);
    expect(width).toBeGreaterThanOrEqual(PENDING_CAST_HOLD_MIN_WIDTH);
    expect(parseFloat(hold.style.left)).toBeCloseTo(panel.left, 2);
    expect(parseFloat(hold.style.top)).toBeCloseTo(panel.bottom - height, 2);
    expectInsidePanel(hold, panel);
    expect(castingBadge(hold).className).toBe(CASTING_BADGE_CLASS);
    expect(outlineOf(hold)).toBe("");
    expect(hold.style.clipPath).toBe("");
    expect(hold.style.visibility).not.toBe("hidden");
  });

  it("draws no held copy when the panel is too small to read", () => {
    setViewport(390, 844);
    const panel = new DOMRect(0, 0, 80, 60);
    mountStage(new DOMRect(0, 0, 100, 140), panel, panel);
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    render(<PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />);
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toBeNull();
    expect(document.querySelector('[data-pending-cast-hold-mode="none"]')).not.toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(false);
  });

  it("fits an entry fully scrolled out of the pile scroller inside the panel's visible box", () => {
    const panel = new DOMRect(17, 200, 139, 200);
    mountStage(new DOMRect(17, 500, 139, 194), panel, panel);
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    const hold = renderHold();
    const height = parseFloat(hold.style.height);
    expectInsidePanel(hold, panel);
    expect(parseFloat(hold.style.left)).toBeCloseTo(panel.left, 2);
    expect(parseFloat(hold.style.top)).toBeCloseTo(panel.bottom - height, 2);
    expect(hold.style.visibility).not.toBe("hidden");
    expect(castingBadge(hold).className).toBe(CASTING_BADGE_CLASS);
    expect(outlineOf(hold)).toBe("");
  });

  it("stands exactly on a fully visible entry whose Casting tag fits inside the panel", () => {
    const panel = new DOMRect(17, 200, 139, 300);
    mountStage(new DOMRect(30, 210, 100, 140), panel, panel);
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    const hold = renderHold();
    expect(boxOf(hold)).toEqual({ left: "30px", top: "210px", width: "100px", height: "140px" });
    expectInsidePanel(hold, panel);
    expect(castingBadge(hold).className).toBe(CASTING_BADGE_CLASS);
    expect(outlineOf(hold)).toBe("");
    expect(hold.style.clipPath).toBe("");
    expect(hold.style.visibility).not.toBe("hidden");
  });

  it("draws no held copy when the collapsed stack tab is too narrow to read", () => {
    const panel = mountClipper(document.body, { "data-testid": "stack-panel" },
      new DOMRect(600, 180, 100, 140), { x: "hidden", y: "hidden" });
    mountBox({ "data-testid": "stack-collapsed-tab" }, () => new DOMRect(620, 210, 44, 64));
    panel.appendChild(document.querySelector('[data-testid="stack-collapsed-tab"]')!);
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    render(<PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />);
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toBeNull();
    expect(document.querySelector('[data-pending-cast-hold-mode="none"]')).not.toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(false);
  });

  it("narrows the veil to the stack when the stack shrinks until no held copy fits", () => {
    let entryRect = new DOMRect(120, 80, 100, 140);
    mountStage(() => entryRect);
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    const hold = renderHold();
    expect(hold.dataset.pendingCastHoldMode).toBe("in-slot");
    expect(useAnimationStore.getState().flightVeilScopes.get(X)?.has("except-Stack")).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(true);
    act(() => flushFrames(10));
    expect(frames.size).toBe(0);

    entryRect = new DOMRect(120, 80, 20, 140);
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      flushFrames(1);
    });
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toBeNull();
    expect(document.querySelector('[data-pending-cast-hold-mode="none"]')).not.toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(false);
  });

  it("wakes only when the prompt identity changes, not on an ordinary game-state commit", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    const state = pendingState(visibleElves());
    setGameStoreForTest({ gameState: state });
    renderHold();
    act(() => flushFrames(10));
    expect(frames.size).toBe(0);
    const callsAtRest = rafCalls;

    act(() => useGameStore.setState({
      gameState: {
        ...state,
        waiting_for: structuredClone(state.waiting_for),
        pending_cast: state.pending_cast ? structuredClone(state.pending_cast) : undefined,
      },
    }));
    expect(frames.size).toBe(0);
    expect(rafCalls).toBe(callsAtRest);

    act(() => useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 0 } } as never }));
    expect(frames.size).toBe(1);
  });

  it("draws no held copy when the fallback has no clear spot", () => {
    mountBox({ "data-hand-lift": "" }, () => new DOMRect(0, 0, 1024, 768));
    setGameStoreForTest({ gameState: pendingState(visibleElves()) });
    render(<PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />);
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toBeNull();
    expect(document.querySelector('[data-pending-cast-hold-mode="none"]')).not.toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(false);
  });

  it("renders another seat's hidden face-down pending cast (morph/disguise) as the default card back when that seat has no sleeve", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    const hiddenOtherSeat = elves.ownedBy(4)
      .params({ display_visible_to_viewer: false, face_down: true }).inHand().build();
    setGameStoreForTest({ gameState: pendingState(hiddenOtherSeat) });
    const hold = renderHold();
    expect(boxOf(hold)).toEqual({ left: "120px", top: "80px", width: "100px", height: "140px" });
    expect(outlineOf(hold)).toBe("");
    expect(hold.querySelector("[data-animation-face]")).toBeNull();
    expect(hold.querySelector("img")).toHaveAttribute("src", "card-back.png");
    expect(castingBadge(hold).className).toBe(CASTING_BADGE_CLASS);
  });

  it("keeps the controller-visible face-down morph cast on its back, never the underlying face", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    const faceDown = visibleElves();
    faceDown.face_down = true;
    setGameStoreForTest({ gameState: pendingState(faceDown) });
    const hold = renderHold();
    expect(hold.querySelector("[data-animation-face]")).toBeNull();
    expect(hold.querySelector("img")).toHaveAttribute("src", "card-back.png");
  });

  it("renders the held copy's Casting tag with StackEntry's exact classes and style for the same card height", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    const state = pendingState(visibleElves());
    setGameStoreForTest({ gameState: state });
    const entry = buildStackEntry({
      id: X, source_id: X, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
    });
    render(<StackEntry entry={entry} index={0} isTop isPending cardSize={{ width: 100, height: 140 }} />);
    const stackEntry = document.querySelector<HTMLElement>(`[data-stack-entry="${X}"][role="group"]`)!;
    const stackBadge = within(stackEntry).getByText("Casting…");
    render(<PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />);
    const hold = document.querySelector<HTMLElement>(`[data-pending-cast-hold="${X}"]`)!;
    const heldBadge = castingBadge(hold);
    expect(heldBadge.className).toBe(stackBadge.className);
    expect(heldBadge.getAttribute("style")).toBe(stackBadge.getAttribute("style"));
    expect(heldBadge.textContent).toBe(stackBadge.textContent);
  });

  it("shows the viewer's own cast with the You pill in the viewer's seat colour inside the stack slot", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Alice"]]) });
    setGameStoreForTest({
      gameMode: "online",
      gameState: pendingState(visibleElves(), { players: buildPlayers([0, 1, 2, 3]), seat_order: [0, 1, 2, 3] }),
    });
    const hold = renderHold();
    const caster = within(hold).getByTestId("pending-cast-hold-caster");
    expect(caster.tagName).not.toBe("BUTTON");
    expect(caster).not.toHaveAttribute("role");
    const pill = casterPill(hold);
    expect(pill).toHaveTextContent(/^You$/);
    expect(pill.style.backgroundColor).toBe(SEAT_COLORS[0]);
    const cardSize = { width: 100, height: 140 };
    expect(caster.style.left).toBe(`${stackNameTagLeftPx(cardSize, true, "left", false, false)}px`);
    expect(caster.style.top).toBe(`${stackNameTagHitTopPx(cardSize.height)}px`);
    expect(caster.style.paddingTop).toBe(`${stackNameTagPillOffsetPx(cardSize.height)}px`);
    expect(caster.style.maxWidth).toBe(stackNameTagMaxWidthStyle(cardSize.height));
  });

  it("shows seat zero's real name to a spectator watching a held Lightning Bolt cast", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: true, playerNames: new Map([[0, "Alice"]]) });
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant().inHand().build();
    const gameState = pendingState(bolt, {
      derived: { stack_entry_details: { [X]: { source_name: "Lightning Bolt", kind_label: "Spell", is_pending: true } } },
    });
    setGameStoreForTest({ gameMode: "spectate", gameState });

    expect(casterPill(renderHold())).toHaveTextContent(/^Alice$/);
  });

  it("shows an opponent's face-down cast with their display name and seat colour", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    useMultiplayerStore.setState({ playerNames: new Map([[1, "Opponent One"]]) });
    const hiddenOtherSeat = elves.ownedBy(1).params({ display_visible_to_viewer: false }).inHand().build();
    setGameStoreForTest({
      gameState: pendingState(hiddenOtherSeat, {
        stack: [buildStackEntry({ id: X, source_id: X, controller: 1 })],
        players: buildPlayers([0, 1, 2, 3]),
        seat_order: [0, 1, 2, 3],
      }),
    });
    const hold = renderHold();
    expect(hold.querySelector("img")).toHaveAttribute("src", "card-back.png");
    const pill = casterPill(hold);
    expect(pill).toHaveTextContent(/^Opponent One$/);
    expect(pill.style.backgroundColor).toBe(SEAT_COLORS[1]);
  });

  it("renders the held copy's controller pill with StackEntry's exact classes, style and placement", () => {
    mountStage(new DOMRect(120, 80, 100, 140));
    const state = pendingState(visibleElves(), { players: buildPlayers([0, 1, 2, 3]), seat_order: [0, 1, 2, 3] });
    setGameStoreForTest({ gameState: state });
    const entry = buildStackEntry({
      id: X, source_id: X, controller: 0,
      kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
    });
    render(<StackEntry entry={entry} index={0} isTop isPending cardSize={{ width: 100, height: 140 }} />);
    const stackTag = document.querySelector<HTMLElement>(`[data-stack-entry="${X}"] [data-testid="stack-controller-name"]`)!;
    const stackPill = within(stackTag).getByTestId("stack-controller-name-pill");
    render(<PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />);
    const hold = document.querySelector<HTMLElement>(`[data-pending-cast-hold="${X}"]`)!;
    const caster = within(hold).getByTestId("pending-cast-hold-caster");
    const heldPill = casterPill(hold);
    expect(heldPill.className).toBe(stackPill.className);
    expect(heldPill.getAttribute("style")).toBe(stackPill.getAttribute("style"));
    expect(heldPill.innerHTML).toBe(stackPill.innerHTML);
    expect(heldPill.textContent).toBe(stackPill.textContent);
    expect(caster.style.left).toBe(stackTag.style.left);
    expect(caster.style.top).toBe(stackTag.style.top);
    expect(caster.style.maxWidth).toBe(stackTag.style.maxWidth);
    expect(caster.style.paddingTop).toBe(stackTag.style.paddingTop);
  });
});

describe("with no held copy to draw, the card stays hidden off the stack", () => {
  function castSpell(objectId: number): ObjectAction {
    return { type: "CastSpell", data: { object_id: objectId, card_id: 1, targets: [] } };
  }
  function collapsedNoCopy() {
    setViewport(390, 844);
    mountBox({ "data-testid": "stack-collapsed-tab" }, () => new DOMRect(300, 200, 44, 64));
  }
  function stackEntry() {
    return buildStackEntry({
      id: X, source_id: X, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
    });
  }

  it("keeps the hand copy hidden while the stack entry stays visible with its Casting badge", () => {
    collapsedNoCopy();
    const state = pendingState(visibleElves(), { players: buildPlayers([{ id: 0, hand: [X] }, 1]) });
    setGameStoreForTest({ gameState: state, spellCosts: {}, legalActionsByObject: {} });
    render(<>
      <PlayerHand />
      <StackEntry entry={stackEntry()} index={0} isTop isPending cardSize={{ width: 100, height: 140 }} />
      <PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />
    </>);
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toBeNull();
    expect(document.querySelector('[data-pending-cast-hold-mode="none"]')).not.toBeNull();
    const handCard = document.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${X}"]`);
    expect(handCard).not.toBeNull();
    expect(handCard!.style.visibility).toBe("hidden");
    expect(handCard!.classList.contains("invisible")).toBe(true);
    const stackCard = document.querySelector<HTMLElement>(`[data-stack-entry="${X}"]`);
    expect(stackCard).not.toBeNull();
    expect(stackCard!.style.visibility).not.toBe("hidden");
    expect(within(stackCard!).getByText("Casting…")).toBeTruthy();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Stack")).toBe(false);
  });

  it("keeps a castable graveyard fan copy hidden while the stack entry stays visible", () => {
    collapsedNoCopy();
    const graveyardElves = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1).inGraveyard().build();
    const state = pendingState(graveyardElves, { players: buildPlayers([{ id: 0, graveyard: [X] }, 1]) });
    setGameStoreForTest({
      gameState: state, spellCosts: {}, legalActionsByObject: { [String(X)]: [castSpell(X)] },
    });
    render(<>
      <PlayerHand />
      <StackEntry entry={stackEntry()} index={0} isTop isPending cardSize={{ width: 100, height: 140 }} />
      <PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />
    </>);
    expect(document.querySelector('[data-pending-cast-hold-mode="none"]')).not.toBeNull();
    const fanCard = document.querySelector<HTMLElement>(
      `[data-zone-fan-card][data-object-id="${X}"]`,
    );
    expect(fanCard).not.toBeNull();
    expect(fanCard!.style.visibility).toBe("hidden");
    expect(fanCard!.classList.contains("invisible")).toBe(true);
    const stackCard = document.querySelector<HTMLElement>(`[data-stack-entry="${X}"]`);
    expect(stackCard).not.toBeNull();
    expect(stackCard!.style.visibility).not.toBe("hidden");
    expect(within(stackCard!).getByText("Casting…")).toBeTruthy();
  });

  it("never uncovers the hand copy across an in-slot -> none -> in-slot switch", () => {
    let entryRect = new DOMRect(120, 80, 100, 140);
    mountStage(() => entryRect);
    const state = pendingState(visibleElves(), { players: buildPlayers([{ id: 0, hand: [X] }, 1]) });
    setGameStoreForTest({ gameState: state, spellCosts: {}, legalActionsByObject: {} });
    render(<>
      <PlayerHand />
      <PendingCastHoldCard motionEnabled flyingIds={new Set<number>()} />
    </>);
    const handCard = () => document.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${X}"]`)!;
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)?.getAttribute("data-pending-cast-hold-mode")).toBe("in-slot");
    expect(handCard().style.visibility).toBe("hidden");
    act(() => flushFrames(10));

    const veiledStates: boolean[] = [];
    const unsubscribe = useAnimationStore.subscribe((next) => {
      veiledStates.push(flightVeilCovers(next, X, "Hand"));
    });
    try {
      entryRect = new DOMRect(120, 80, 20, 140);
      act(() => {
        window.dispatchEvent(new Event("scroll"));
        flushFrames(1);
      });
      expect(document.querySelector('[data-pending-cast-hold-mode="none"]')).not.toBeNull();
      expect(handCard().style.visibility).toBe("hidden");

      entryRect = new DOMRect(120, 80, 100, 140);
      act(() => {
        window.dispatchEvent(new Event("scroll"));
        flushFrames(1);
      });
      expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)?.getAttribute("data-pending-cast-hold-mode")).toBe("in-slot");
      expect(handCard().style.visibility).toBe("hidden");
    } finally {
      unsubscribe();
    }
    expect(veiledStates.length).toBeGreaterThan(0);
    expect(veiledStates.every(Boolean)).toBe(true);
  });
});

describe("a held face-down copy's sleeve", () => {
  const SLASH = { type: "Pattern", pattern: "Slash", color: "#763137" } as const;
  const WAVES = { type: "Pattern", pattern: "Waves", color: "#082d39" } as const;
  const players = () => buildPlayers([
    0,
    { id: 1, sleeve: SLASH },
    { id: 2, sleeve: WAVES },
    { id: 3 },
  ]);
  const hiddenCast = (seat: number) =>
    elves.ownedBy(seat).params({ display_visible_to_viewer: false }).inHand().build();

  it.each([
    { seat: 1, cardBackSeats: { [X]: 1 }, expected: sleeveAsset("Slash", "#763137") },
    { seat: 2, cardBackSeats: { [X]: 2 }, expected: sleeveAsset("Waves", "#082d39") },
    { seat: 3, cardBackSeats: {} as Record<number, number>, expected: "card-back.png" },
  ])("draws seat $seat's own sleeve (or the default back when it has none) from the engine's projected card_back_seats", ({ seat, cardBackSeats, expected }) => {
    mountStage(new DOMRect(120, 80, 100, 140));
    const object = hiddenCast(seat);
    setGameStoreForTest({
      gameState: pendingState(object, { players: players(), card_back_seats: cardBackSeats }),
    });
    const hold = renderHold();
    expect(hold.querySelector("[data-animation-face]")).toBeNull();
    expect(hold.querySelector("img")).toHaveAttribute("src", expected);
  });
});
