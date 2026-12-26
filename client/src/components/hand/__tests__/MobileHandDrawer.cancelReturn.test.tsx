import { act, cleanup, fireEvent, render } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, GameState } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress.ts";
import { flightVeilAt, flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildLegalActionsResult,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildStackEntry,
} from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
// vi.mock is hoisted above the static imports, so React can only be reached
// through a dynamic import inside the factory.
vi.mock("../../animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(async () => undefined),
  dispatchActionWithOutcome: vi.fn(),
  dispatchInteraction: vi.fn(),
}));
vi.mock("../../../hooks/useIsMobile.ts", () => ({ useIsMobile: () => false }));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const BOLT = 31;
const CAST: GameAction = { type: "CastSpell", data: { object_id: BOLT, card_id: BOLT, targets: [] } };
const PRIMARY = { pointerId: 1, isPrimary: true, button: 0 };
const FLIGHT = '[data-board-card-flight="stack-transfer"]';

/** Lightning Bolt — “Lightning Bolt deals 3 damage to any target.” */
const bolt = (zone: "Hand" | "Stack") => buildGameObject({
  id: BOLT,
  card_id: BOLT,
  name: "Lightning Bolt",
  zone,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
});

/** CR 733.1: an undone cast returns its card to its origin zone. */
const CANCELLED: GameEvent = {
  type: "SpellCastCancelled",
  data: { player_id: 0, object_id: BOLT, returned_to: "Hand" },
};

function states(): { pre: GameState; post: GameState } {
  const pre = buildGameState({
    players: buildPlayers([0, 1]),
    objects: buildObjectMap(bolt("Stack")),
    stack: [buildStackEntry({
      id: BOLT, source_id: BOLT, controller: 0,
      kind: { type: "Spell", data: { card_id: BOLT, ability: { targets: [] } } },
    })],
    waiting_for: buildManaPaymentWaitingFor(),
    has_pending_cast: true,
    pending_cast: buildPendingCast({ object_id: BOLT }),
  });
  const post = buildGameState({
    players: buildPlayers([{ id: 0, hand: [BOLT] }, { id: 1 }]),
    objects: buildObjectMap(bolt("Hand")),
  });
  return { pre, post };
}

// happy-dom's DOMMatrix rejects the relative-length transforms framer-motion
// writes while the drawer slides (`y: "100%"`), and a flight's `nodeLinear`
// parses every ancestor's computed transform. Geometry comes from mocked rects
// here, so identity is enough for every transform.
class IdentityMatrix {
  a = 1; b = 0; c = 0; d = 1; e = 0; f = 0;
  m41 = 0; m42 = 0;
  scale(_x?: number, _y?: number) { return this; }
  rotate(_angle?: number) { return this; }
  multiply(_other: unknown) { return this; }
}

beforeEach(() => {
  vi.stubGlobal("DOMMatrixReadOnly", IdentityMatrix);
  vi.stubGlobal("DOMMatrix", IdentityMatrix);
  vi.useFakeTimers();
  useAnimationStore.getState().clearQueue();
  useUiStore.setState(useUiStore.getInitialState());
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
    cardPreviewHoverDelayMs: 0,
  });
});

afterEach(() => {
  cancelPresentationTails();
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  useUiStore.setState(useUiStore.getInitialState());
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function startReturn(drawerOpen = false): HTMLElement {
  const { pre, post } = states();
  const steps = normalizeEvents([CANCELLED], { preEventState: pre, postEventState: post });
  const panel = document.createElement("div");
  panel.setAttribute("data-testid", "stack-panel");
  panel.getBoundingClientRect = () => new DOMRect(600, 100, 200, 300);
  const hold = document.createElement("div");
  hold.setAttribute("data-pending-cast-hold", String(BOLT));
  hold.getBoundingClientRect = () => new DOMRect(620, 160, 100, 140);
  Object.defineProperty(hold, "offsetWidth", { value: 100 });
  Object.defineProperty(hold, "offsetHeight", { value: 140 });
  document.body.append(panel, hold);

  useUiStore.setState({ mobileHandOpen: drawerOpen });
  useGameStore.setState({ gameMode: "local", gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: 0 });
  const animation = useAnimationStore.getState();
  animation.setAnimationNewState(post);
  animation.enqueueSteps(steps, 1);
  const { container } = render(<>
    <AnimationOverlay containerRef={containerRef} />
    <PlayerHand />
    <MobileHandDrawer />
  </>);
  expect(useAnimationStore.getState().activeStep?.duration).toBe(0);

  act(() => {
    useGameStore.getState().commitEngineSnapshot(
      { state: post, seq: 1, legalResult: buildLegalActionsResult({
        actions: [CAST],
        legalActionsByObject: { [BOLT]: [CAST] },
      }) },
      { events: [CANCELLED], presentedEvents: [CANCELLED] },
    );
    hold.remove();
  });

  const handCard = container.querySelector<HTMLElement>(drawerOpen
    ? `[data-drawer-card="${BOLT}"]`
    : `[data-hand-card][data-object-id="${BOLT}"]`)!;
  const anchor = drawerOpen ? handCard : handCard.querySelector<HTMLElement>("[data-draw-hand-card]")!;
  anchor.getBoundingClientRect = () => new DOMRect(120, 400, 60, 84);
  Object.defineProperty(anchor, "offsetWidth", { value: 60 });
  Object.defineProperty(anchor, "offsetHeight", { value: 84 });
  if (drawerOpen) {
    const grid = handCard.closest<HTMLElement>("[data-draw-drawer-hand]")!;
    grid.getBoundingClientRect = () => new DOMRect(0, 100, 400, 500);
    Object.defineProperty(grid, "offsetWidth", { value: 400 });
  }

  act(() => { vi.advanceTimersToNextFrame(); });
  expect(document.querySelector(FLIGHT)).toHaveStyle({ visibility: "visible" });
  expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Hand")).toBe(true);
  expect(handCard).not.toHaveStyle({ visibility: "hidden" });
  return handCard;
}

function expectFlightEnded() {
  expect(document.querySelector(FLIGHT)).not.toBeInTheDocument();
  expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Hand")).toBe(false);
}

describe("hand input during a cancelled cast return", () => {
  it("settles the return when the drawer opens mid-flight", () => {
    startReturn();
    act(() => { useUiStore.getState().setMobileHandOpen(true); });
    expectFlightEnded();
  });

  it.each(["mouse", "touch"])("casts once on the drawer card's first %s press", (pointerType) => {
    const card = startReturn(true);
    expect(card).toHaveStyle({ opacity: "0" });
    const contact = { ...PRIMARY, pointerType };
    expect(fireEvent.pointerDown(card, contact)).toBe(true);
    expectFlightEnded();
    expect(card).toHaveStyle({ opacity: "1" });
    expect(dispatchAction).not.toHaveBeenCalled();
    fireEvent.pointerUp(card, contact);
    fireEvent.click(card, { detail: 1 });
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(CAST);
  });

  it("starts a drawer touch preview from the press that interrupts the return", () => {
    const card = startReturn(true);
    const contact = { ...PRIMARY, pointerType: "touch" };
    fireEvent.pointerDown(card, contact);
    expectFlightEnded();
    act(() => { vi.advanceTimersByTime(LONG_PRESS_DELAY_MS); });
    expect(useUiStore.getState().inspectedObjectId).toBe(BOLT);
    fireEvent.pointerUp(card, contact);
    fireEvent.click(card, { detail: 1 });
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("continues the fan press as the usual select click and double-click to play", () => {
    const card = startReturn();
    expect(card).toHaveClass("opacity-0!");
    const contact = { ...PRIMARY, pointerType: "mouse" };
    fireEvent.pointerDown(card, contact);
    expectFlightEnded();
    expect(card).not.toHaveClass("opacity-0!");
    fireEvent.pointerUp(card, contact);
    fireEvent.click(card, { detail: 1 });
    expect(useUiStore.getState().inspectedObjectId).toBe(BOLT);
    expect(dispatchAction).not.toHaveBeenCalled();
    fireEvent.pointerDown(card, contact);
    fireEvent.pointerUp(card, contact);
    fireEvent.click(card, { detail: 2 });
    fireEvent.doubleClick(card, { detail: 2 });
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(CAST);
  });

  it.each(["{Enter}", "[Space]"])("finishes the drawer return before native %s activation", async (keys) => {
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    vi.stubGlobal("jest", { advanceTimersByTime: vi.advanceTimersByTime });
    const card = startReturn(true);
    act(() => card.focus());
    expect(card).toHaveFocus();
    const veiledWhenSubmitted: boolean[] = [];
    vi.mocked(dispatchAction).mockImplementationOnce(async () => {
      veiledWhenSubmitted.push(flightVeilCovers(useAnimationStore.getState(), BOLT, "Hand"));
    });
    await user.keyboard(keys);
    expectFlightEnded();
    expect(veiledWhenSubmitted).toEqual([false]);
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(CAST);
  });

  it("keeps a normal draw hidden instead of finishing it on press", () => {
    const { post } = states();
    useGameStore.setState({ gameMode: "local", gameState: post, waitingFor: post.waiting_for });
    useUiStore.setState({ mobileHandOpen: true });
    const release = useAnimationStore.getState().holdDrawVeil(BOLT);
    const { container } = render(<><PlayerHand /><MobileHandDrawer /></>);
    const cards = container.querySelectorAll<HTMLElement>(
      `[data-hand-card][data-object-id="${BOLT}"], [data-drawer-card="${BOLT}"]`,
    );
    expect(cards).toHaveLength(2);
    for (const card of cards) {
      expect(card).toHaveStyle({ visibility: "hidden" });
      if (card.hasAttribute("data-hand-card")) expect(card).toHaveClass("invisible");
      expect(card).not.toHaveClass("opacity-0!");
      fireEvent.pointerDown(card, { ...PRIMARY, pointerType: "mouse" });
      fireEvent.keyDown(card, { key: "Enter" });
      expect(card).toHaveStyle({ visibility: "hidden" });
      expect(useAnimationStore.getState().drawVeils.has(BOLT)).toBe(true);
    }
    expect(useAnimationStore.getState().drawVeils.has(BOLT)).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
    act(release);
    for (const card of cards) expect(card).not.toHaveStyle({ visibility: "hidden" });
  });

  it("releases the typed return veil once when its completion runs twice", () => {
    startReturn(true);
    const scope = flightVeilAt(useAnimationStore.getState(), BOLT, "Hand");
    expect(scope).toMatchObject({ kind: "cancelled-cast-return" });
    if (typeof scope !== "object") throw new Error("expected a cancelled-cast-return veil");
    const unveil = vi.spyOn(useAnimationStore.getState(), "unveilFlight");
    act(() => {
      scope.complete();
      scope.complete();
    });
    expectFlightEnded();
    expect(unveil).toHaveBeenCalledExactlyOnceWith(BOLT, scope);
    expect(useAnimationStore.getState().flightVeilScopes.has(BOLT)).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(false);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("does not make an opponent's cancelled cast return interruptible from the hand surface", () => {
    const opponentBolt = (zone: "Hand" | "Stack") => buildGameObject({
      id: BOLT,
      card_id: BOLT,
      name: "Lightning Bolt",
      zone,
      owner: 1,
      controller: zone === "Stack" ? 0 : 1,
      display_visible_to_viewer: true,
      card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    });
    const pre = buildGameState({
      players: buildPlayers([0, 1]),
      objects: buildObjectMap(opponentBolt("Stack")),
      stack: [buildStackEntry({
        id: BOLT, source_id: BOLT, controller: 0,
        kind: { type: "Spell", data: { card_id: BOLT, ability: { targets: [] } } },
      })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: BOLT }),
    });
    const post = buildGameState({
      players: buildPlayers([{ id: 0 }, { id: 1, hand: [BOLT] }]),
      objects: buildObjectMap(opponentBolt("Hand")),
    });
    const steps = normalizeEvents([CANCELLED], { preEventState: pre, postEventState: post });
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", String(BOLT));
    entry.getBoundingClientRect = () => new DOMRect(620, 160, 100, 140);
    Object.defineProperty(entry, "offsetWidth", { value: 100 });
    Object.defineProperty(entry, "offsetHeight", { value: 140 });
    // The opponent's hand row is the return flight's destination; without it
    // the flight has no aim and completes on its first frame.
    const row = document.createElement("div");
    row.setAttribute("data-opponent-hand", "1");
    Object.defineProperty(row, "offsetWidth", { value: 600 });
    row.getBoundingClientRect = () => new DOMRect(0, 0, 600, 120);
    const handCard = document.createElement("div");
    handCard.setAttribute("data-opponent-hand-card", String(BOLT));
    Object.defineProperty(handCard, "offsetWidth", { value: 63 });
    Object.defineProperty(handCard, "offsetHeight", { value: 88 });
    handCard.getBoundingClientRect = () => new DOMRect(250, 20, 63, 88);
    row.append(handCard);
    document.body.append(entry, row);

    useUiStore.setState({ mobileHandOpen: false });
    useGameStore.setState({ gameMode: "local", gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: 0 });
    const animation = useAnimationStore.getState();
    animation.setAnimationNewState(post);
    animation.enqueueSteps(steps, 1);
    render(<AnimationOverlay containerRef={containerRef} />);
    act(() => {
      useGameStore.getState().commitEngineSnapshot(
        { state: post, seq: 1, legalResult: buildLegalActionsResult() },
        { events: [CANCELLED], presentedEvents: [CANCELLED] },
      );
    });
    act(() => { vi.advanceTimersToNextFrame(); });

    expect(document.querySelector(FLIGHT)).toHaveStyle({ visibility: "visible" });
    // Only the viewer's own hand gets the typed, interruptible scope. Another
    // seat's return keeps the plain full veil, which exposes no completion.
    expect(useAnimationStore.getState().flightVeilScopes.get(BOLT)?.has("all")).toBe(true);
    expect(flightVeilAt(useAnimationStore.getState(), BOLT, "Hand")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Hand")).toBe(true);
  });
});
