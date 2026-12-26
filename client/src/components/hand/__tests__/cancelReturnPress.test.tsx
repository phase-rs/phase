/**
 * F4: a press on the real hand card ends a cancelled cast's return and continues
 * as that card's ordinary input. Mounts the real overlay, hand fan and drawer;
 * the returned Lightning Bolt is pressed before its return flight lands.
 */
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, GameState } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { holdFlightVeil } from "../../../animation/presenters/flightVeilHold.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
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
const HAND_SELECTOR = `[data-hand-card][data-object-id="${BOLT}"]`;
const DRAWER_SELECTOR = `[data-drawer-card="${BOLT}"]`;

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

function startReturn(drawerOpen = false, slim = false): HTMLElement {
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
    <PlayerHand slimBar={slim} />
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

  const handCard = container.querySelector<HTMLElement>(drawerOpen ? DRAWER_SELECTOR : HAND_SELECTOR)!;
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

function renderPlayableHand(slim: boolean) {
  const { post } = states();
  useGameStore.setState({
    gameMode: "local",
    gameState: post,
    waitingFor: post.waiting_for,
    legalActions: [CAST],
    legalActionsByObject: { [BOLT]: [CAST] },
  });
  useUiStore.setState({ mobileHandOpen: true });
  return render(<><PlayerHand slimBar={slim} /><MobileHandDrawer /></>);
}

describe("press on a card returning from a cancelled cast", () => {
  it.each([
    ["mouse", "classic"], ["touch", "classic"], ["mouse", "slim"], ["touch", "slim"],
  ])("ends the fan return on the first %s press in the %s fan and continues as select + double-click", (pointerType, fan) => {
    const card = startReturn(false, fan === "slim");
    expect(card.closest("[data-slim-player-hand]") !== null).toBe(fan === "slim");
    expect(card).toHaveClass("opacity-0!");
    const contact = { ...PRIMARY, pointerType };
    fireEvent.pointerDown(card, contact);
    expectFlightEnded();
    expect(card).not.toHaveClass("opacity-0!");
    expect(card).not.toHaveStyle({ visibility: "hidden" });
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

  it.each([["classic", false], ["slim", true]] as const)(
    "keeps a held press on the returned %s fan card as a preview without casting",
    (_label, slim) => {
      const card = startReturn(false, slim);
      const slimFan = document.querySelector<HTMLElement>("[data-slim-player-hand]");
      if (slim) {
        expect(slimFan).not.toBeNull();
        expect(slimFan).toContainElement(card);
      } else {
        expect(slimFan).toBeNull();
      }
      const contact = { ...PRIMARY, pointerType: "touch" };
      fireEvent.pointerDown(card, contact);
      expectFlightEnded();
      act(() => { vi.advanceTimersByTime(LONG_PRESS_DELAY_MS); });
      expect(useUiStore.getState().inspectedObjectId).toBe(BOLT);
      fireEvent.pointerUp(card, contact);
      // A touch hold's preview closes when the finger lifts (the docked hand's rule).
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      fireEvent.click(card, { detail: 1 });
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(dispatchAction).not.toHaveBeenCalled();
    },
  );

  it.each(["mouse", "touch"])("ends the drawer return on the first %s press and casts once", (pointerType) => {
    const card = startReturn(true);
    expect(card).toHaveStyle({ opacity: "0" });
    const contact = { ...PRIMARY, pointerType };
    fireEvent.pointerDown(card, contact);
    expectFlightEnded();
    expect(card).toHaveStyle({ opacity: "1" });
    expect(card).not.toHaveStyle({ visibility: "hidden" });
    expect(dispatchAction).not.toHaveBeenCalled();
    fireEvent.pointerUp(card, contact);
    fireEvent.click(card, { detail: 1 });
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(CAST);
  });

  it.each(["{Enter}", " "])("finishes the drawer return and casts once on %s", async (keys) => {
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    vi.stubGlobal("jest", { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
    const card = startReturn(true);
    act(() => card.focus());
    expect(card).toHaveFocus();
    await user.keyboard(keys);
    expectFlightEnded();
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(CAST);
  });

  it.each(["classic", "slim"])("keeps a draw veil hidden and a press does not end it (%s fan)", (fan) => {
    const release = useAnimationStore.getState().holdDrawVeil(BOLT);
    const { container } = renderPlayableHand(fan === "slim");
    expect(container.querySelector("[data-slim-player-hand]") !== null).toBe(fan === "slim");
    try {
      const cards = container.querySelectorAll<HTMLElement>(`${HAND_SELECTOR}, ${DRAWER_SELECTOR}`);
      expect(cards).toHaveLength(2);
      for (const card of cards) {
        expect(card).toHaveStyle({ visibility: "hidden" });
        fireEvent.pointerDown(card, { ...PRIMARY, pointerType: "mouse" });
        fireEvent.keyDown(card, { key: "Enter" });
        expect(card).toHaveStyle({ visibility: "hidden" });
      }
      expect(useAnimationStore.getState().drawVeils.has(BOLT)).toBe(true);
      expect(dispatchAction).not.toHaveBeenCalled();
    } finally {
      act(release);
    }
    for (const card of container.querySelectorAll<HTMLElement>(`${HAND_SELECTOR}, ${DRAWER_SELECTOR}`)) {
      expect(card).not.toHaveStyle({ visibility: "hidden" });
    }
  });

  it.each(["classic", "slim"])("keeps a non-cancel flight veil hidden and a press does not release it (%s fan)", (fan) => {
    const release = holdFlightVeil(BOLT);
    const { container } = renderPlayableHand(fan === "slim");
    expect(container.querySelector("[data-slim-player-hand]") !== null).toBe(fan === "slim");
    try {
      const cards = container.querySelectorAll<HTMLElement>(`${HAND_SELECTOR}, ${DRAWER_SELECTOR}`);
      expect(cards).toHaveLength(2);
      for (const card of cards) {
        expect(card).toHaveStyle({ visibility: "hidden" });
        fireEvent.pointerDown(card, { ...PRIMARY, pointerType: "mouse" });
        fireEvent.keyDown(card, { key: " " });
        expect(card).toHaveStyle({ visibility: "hidden" });
      }
      expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Hand")).toBe(true);
      expect(useAnimationStore.getState().flightVeilScopes.get(BOLT)?.has("all")).toBe(true);
      expect(dispatchAction).not.toHaveBeenCalled();
    } finally {
      act(release);
    }
    for (const card of container.querySelectorAll<HTMLElement>(`${HAND_SELECTOR}, ${DRAWER_SELECTOR}`)) {
      expect(card).not.toHaveStyle({ visibility: "hidden" });
    }
  });
});
