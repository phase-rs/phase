import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import * as cardCarry from "../../../animation/cardCarry.ts";
import type { CardCarry } from "../../../animation/cardCarry.ts";
import { fadeUnplayableRose, UNPLAYABLE_GLIDE_MS, UNPLAYABLE_ROSE_SHADOW, UNPLAYABLE_SHAKE_MS } from "../../../animation/unplayableCard.ts";
import { RETURN_SETTLE_FALLBACK_MS } from "../../../hooks/useCardGesture.ts";
import type { DispatchOutcome } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { hoverOwner, useUiStore, isCardGestureHeld } from "../../../stores/uiStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { MobileHeldHandCard } from "../MobileHeldHandCard.tsx";
import { useHandScrubPreview } from "../useHandScrubPreview.ts";

const returnMotion = vi.hoisted(() => ({
  reduced: false,
  shake: vi.fn<() => { promise: Promise<void>; stop: () => void }>(),
  glide: vi.fn<() => Promise<void>>(),
}));

vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof import("framer-motion")>(),
  useReducedMotion: () => returnMotion.reduced,
  useAnimate: function useAnimate() {
    return [useRef<HTMLDivElement>(null), returnMotion.glide];
  },
}));

vi.mock("../../../animation/unplayableCard.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../animation/unplayableCard.ts")>();
  return { ...actual, fadeUnplayableRose: vi.fn(actual.fadeUnplayableRose), shakeUnplayableX: returnMotion.shake };
});

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));

const REFUSAL_RETURN_MS = UNPLAYABLE_SHAKE_MS + UNPLAYABLE_GLIDE_MS;

function rect(left: number, right: number): DOMRect {
  return {
    bottom: 180,
    height: 140,
    left,
    right,
    top: 40,
    width: right - left,
    x: left,
    y: 40,
    toJSON: () => ({}),
  } as DOMRect;
}

function ScrubHarness({
  onOpen,
  enabled = true,
  isPlayable,
  canReleaseToCast,
  onReleaseToCast,
}: {
  onOpen: () => void;
  enabled?: boolean;
  isPlayable?: (objectId: number) => boolean;
  canReleaseToCast?: (objectId: number) => boolean;
  onReleaseToCast?: (objectId: number) => Promise<DispatchOutcome | null | void> | void;
}) {
  const ref = useRef<HTMLDivElement | null>(null);
  const { handlers, consumeClick } = useHandScrubPreview(ref, enabled, {
    isPlayable,
    canReleaseToCast,
    onReleaseToCast,
  });

  return (
    <div
      ref={ref}
      data-testid="hand"
      {...handlers}
      onClick={() => {
        if (!consumeClick()) onOpen();
      }}
    >
      <div data-testid="card-11" data-hand-card data-object-id="11" />
      <div data-testid="card-12" data-hand-card data-object-id="12" />
      <div
        data-testid="zone-wing"
        data-zone-fan-card="Graveyard"
        onMouseEnter={() => useUiStore.getState().inspectObject(13, undefined, "hover", "cursor", "playerHand")}
        onMouseLeave={() => useUiStore.getState().inspectObject(null)}
      />
    </div>
  );
}

function liftHeldCard(clientX = 40, pointerId = 8) {
  const hand = screen.getByTestId("hand");
  hand.getBoundingClientRect = () => rect(0, 200);
  screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);
  screen.getByTestId("card-12").getBoundingClientRect = () => rect(70, 170);
  const contact = { button: 0, clientX, isPrimary: true, pointerId, pointerType: "touch" };
  fireEvent.pointerDown(hand, { ...contact, clientY: 100 });
  act(() => vi.advanceTimersByTime(400));
  const aboveLine = { ...contact, clientY: 10 };
  fireEvent.pointerMove(hand, aboveLine);
  return () => fireEvent.pointerUp(hand, aboveLine);
}

function deferredMotion() {
  let finish!: () => void;
  const promise = new Promise<void>((resolve) => { finish = resolve; });
  return { promise, finish, stop: vi.fn() };
}

const heldCards = new Map([
  [11, buildGameObject({ id: 11, name: "Forest", zone: "Hand" })],
  [12, buildGameObject({ id: 12, name: "Island", zone: "Hand" })],
]);

function HeldFace({ rendered = true }: { rendered?: boolean }) {
  const gesture = useUiStore((s) => s.mobileHandGesture);
  if (!rendered) return null;
  return <MobileHeldHandCard gesture={gesture} object={gesture ? heldCards.get(gesture.objectId) ?? null : null} />;
}

// Hook-only cases drive the completion signal directly. HeldFace below exercises the renderer.
function finishRenderedReturn() {
  act(() => useUiStore.getState().mobileHandGesture?.completeReturn?.());
}

function deferredRefusal() {
  let settle!: (outcome: DispatchOutcome) => void;
  const submission = new Promise<DispatchOutcome>((resolve) => {
    settle = resolve;
  });
  return {
    props: {
      onOpen: vi.fn(),
      isPlayable: () => true,
      canReleaseToCast: () => true,
      onReleaseToCast: vi.fn(() => submission),
    },
    async refuse() {
      await act(async () => {
        settle({ status: "refused", error: new Error("Action refused") });
        await submission;
      });
    },
  };
}

afterEach(() => {
  cleanup();
  returnMotion.reduced = false;
  returnMotion.shake.mockReset();
  returnMotion.glide.mockReset();
  vi.mocked(fadeUnplayableRose).mockClear();
  vi.restoreAllMocks();
  vi.useRealTimers();
  useUiStore.getState().dismissPreview();
  useUiStore.setState({
    isDragging: false,
    cardGestureHoldOwners: new Set(),
    draggingGestureOwners: new Set(),
    cardCarrySettleOwners: new Set(),
    cardReturnPreviewOwners: new Set(),
    mobileHandGesture: null,
  });
  useGameStore.setState({ pendingUndoId: null, waitingFor: null });
});

describe("useHandScrubPreview", () => {
  it("skips a watched player's hidden card under the finger", () => {
    vi.useFakeTimers();
    render(<ScrubHarness onOpen={() => {}} />);
    screen.getByTestId("card-11").dataset.cardBack = "true";
    liftHeldCard(40);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    // Its neighbour can still be held.
    fireEvent.pointerUp(screen.getByTestId("hand"), { button: 0, clientX: 40, clientY: 10, isPrimary: true, pointerId: 8, pointerType: "touch" });
    liftHeldCard(150, 9);
    expect(useUiStore.getState().inspectedObjectId).toBe(12);
  });

  it.each(["lost capture", "outside up", "outside cancel", "desktop viewport", "prompt change"])(
    "clears the held preview and its auto-pass hold on %s",
    (cause) => {
      vi.useFakeTimers();
      const onOpen = vi.fn();
      const onReleaseToCast = vi.fn();
      const { rerender } = render(<ScrubHarness onOpen={onOpen} onReleaseToCast={onReleaseToCast} />);
      const hand = screen.getByTestId("hand");
      const card = screen.getByTestId("card-11");
      card.getBoundingClientRect = () => rect(0, 100);
      const contact = { isPrimary: true, pointerId: 8, pointerType: "touch", clientX: 40, clientY: 100 };
      fireEvent.pointerDown(hand, { ...contact, button: 0 });
      act(() => vi.advanceTimersByTime(400));
      expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
      expect(useUiStore.getState().mobileHandGesture).toMatchObject({ phase: "preview", objectId: 11 });

      switch (cause) {
        case "lost capture":
          fireEvent(hand, new PointerEvent("lostpointercapture", { ...contact, bubbles: true }));
          break;
        case "outside up":
          fireEvent.pointerUp(document.body, contact);
          break;
        case "outside cancel":
          fireEvent.pointerCancel(document.body, contact);
          break;
        case "desktop viewport":
          rerender(<ScrubHarness enabled={false} onOpen={onOpen} onReleaseToCast={onReleaseToCast} />);
          break;
        case "prompt change":
          act(() => useGameStore.setState({ waitingFor: { type: "GameOver", data: { winner: 0 } } }));
          break;
      }

      expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
      expect(useUiStore.getState().mobileHandGesture).toBeNull();
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(card).not.toHaveAttribute("data-hand-touch-active");
      fireEvent.pointerUp(hand, contact);
      expect(onReleaseToCast).not.toHaveBeenCalled();
    },
  );

  it("does not pick a leaving card that lies over its neighbour", () => {
    vi.useFakeTimers();
    render(<ScrubHarness onOpen={() => {}} />);
    // At 95px the second card's middle is the nearer one.
    const release = liftHeldCard(95);
    expect(useUiStore.getState().inspectedObjectId).toBe(12);
    release();
    screen.getByTestId("card-12").setAttribute("inert", "");
    act(() => vi.advanceTimersByTime(1000));
    liftHeldCard(95, 9);
    expect(useUiStore.getState().inspectedObjectId).toBe(11);
  });

  it("leaves a castable zone wing's pointer stream to its own drag gesture", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    render(<ScrubHarness onOpen={onOpen} />);

    fireEvent.pointerDown(screen.getByTestId("zone-wing"), {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 3,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));

    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
  });

  it("holds to preview, scrubs adjacent cards, and suppresses the release click", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    render(<ScrubHarness onOpen={onOpen} />);
    const hand = screen.getByTestId("hand");
    const first = screen.getByTestId("card-11");
    const second = screen.getByTestId("card-12");
    first.getBoundingClientRect = () => rect(0, 100);
    second.getBoundingClientRect = () => rect(0, 100);
    const carriedFace = document.createElement("div");
    carriedFace.dataset.cardCarry = "";
    carriedFace.getBoundingClientRect = () => rect(70, 170);
    second.append(carriedFace);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 7,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));

    expect(useUiStore.getState().inspectedObjectId).toBe(11);
    expect(useUiStore.getState().previewSticky).toBe(true);
    expect(first).toHaveAttribute("data-hand-touch-active", "true");

    fireEvent.pointerMove(hand, {
      clientX: 140,
      clientY: 100,
      isPrimary: true,
      pointerId: 7,
      pointerType: "touch",
    });

    expect(useUiStore.getState().inspectedObjectId).toBe(12);
    expect(first).not.toHaveAttribute("data-hand-touch-active");
    expect(second).toHaveAttribute("data-hand-touch-active", "true");
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({
      sourceOrigin: { centerX: 120 },
      grabX: 20,
      grabY: -10,
    });

    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 140,
      clientY: 100,
      isPrimary: true,
      pointerId: 7,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(100));
    fireEvent.click(hand);

    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(second).not.toHaveAttribute("data-hand-touch-active");
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("publishes the centred touch hold across a scrub and clears it on lift", () => {
    vi.useFakeTimers();
    render(<ScrubHarness onOpen={vi.fn()} />);
    const hand = screen.getByTestId("hand");
    const first = screen.getByTestId("card-11");
    const second = screen.getByTestId("card-12");
    first.getBoundingClientRect = () => rect(0, 100);
    second.getBoundingClientRect = () => rect(70, 170);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 31,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(399));
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(useUiStore.getState().touchHoldObjectId).toBe(11);

    fireEvent.pointerMove(hand, {
      clientX: 140,
      clientY: 100,
      isPrimary: true,
      pointerId: 31,
      pointerType: "touch",
    });
    expect(useUiStore.getState().touchHoldObjectId).toBe(12);

    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 140,
      clientY: 100,
      isPrimary: true,
      pointerId: 31,
      pointerType: "touch",
    });
    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
  });

  it("ends the centred hold when its active card leaves the DOM", async () => {
    vi.useFakeTimers();
    render(<ScrubHarness onOpen={vi.fn()} />);
    const hand = screen.getByTestId("hand");
    const first = screen.getByTestId("card-11");
    first.getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 41,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    expect(useUiStore.getState().touchHoldObjectId).toBe(11);
    expect(first).toHaveAttribute("data-hand-touch-active", "true");

    // The held card is cast/filtered away while the finger is still down.
    await act(async () => {
      first.remove();
      await Promise.resolve();
    });

    expect(useUiStore.getState().touchHoldObjectId).toBeNull();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
  });

  it("allows a deliberate tap after consuming a held preview's delayed click", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    render(<ScrubHarness onOpen={onOpen} />);
    const hand = screen.getByTestId("hand");
    const first = screen.getByTestId("card-11");
    first.getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 10,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 10,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(100));
    fireEvent.click(hand);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 11,
      pointerType: "touch",
    });
    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 11,
      pointerType: "touch",
    });
    fireEvent.click(hand);

    expect(onOpen).toHaveBeenCalledOnce();
  });

  it("moves a playable held preview and casts only after it enters the gold range", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    const onReleaseToCast = vi.fn();
    render(
      <ScrubHarness
        onOpen={onOpen}
        isPlayable={(objectId) => objectId === 11}
        canReleaseToCast={(objectId) => objectId === 11}
        onReleaseToCast={onReleaseToCast}
      />,
    );
    const hand = screen.getByTestId("hand");
    const first = screen.getByTestId("card-11");
    hand.getBoundingClientRect = () => rect(0, 200);
    first.getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 15,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));

    expect(useUiStore.getState().mobileHandGesture).toMatchObject({
      objectId: 11,
      phase: "preview",
      sourceOrigin: {
        bottom: 180,
        centerX: 50,
        height: 140,
        rotation: 0,
        top: 40,
        width: 100,
      },
      offsetX: 0,
      offsetY: 0,
      playable: true,
      castReady: false,
    });

    fireEvent.pointerMove(hand, {
      clientX: 45,
      clientY: 88,
      isPrimary: true,
      pointerId: 15,
      pointerType: "touch",
    });

    expect(useUiStore.getState().mobileHandGesture).toMatchObject({
      objectId: 11,
      phase: "preview",
      castReady: false,
    });

    // Crossing above the hand is not sufficient by itself: the card remains
    // blue until the larger hand-specific cast distance is also crossed.
    fireEvent.pointerMove(hand, {
      clientX: 48,
      clientY: 39,
      isPrimary: true,
      pointerId: 15,
      pointerType: "touch",
    });

    expect(useUiStore.getState().mobileHandGesture).toMatchObject({
      objectId: 11,
      phase: "drag",
      castReady: false,
    });

    fireEvent.pointerMove(hand, {
      clientX: 52,
      clientY: 10,
      isPrimary: true,
      pointerId: 15,
      pointerType: "touch",
    });

    expect(useUiStore.getState().mobileHandGesture).toMatchObject({
      objectId: 11,
      phase: "drag",
      offsetX: 12,
      offsetY: -90,
      playable: true,
      castReady: true,
    });

    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 52,
      clientY: 10,
      isPrimary: true,
      pointerId: 15,
      pointerType: "touch",
    });

    expect(onReleaseToCast).toHaveBeenCalledOnce();
    expect(onReleaseToCast).toHaveBeenCalledWith(11);
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("disarms casting after returning toward the hand, including at pointer release", () => {
    vi.useFakeTimers();
    const onReleaseToCast = vi.fn();
    render(
      <ScrubHarness
        onOpen={vi.fn()}
        isPlayable={(objectId) => objectId === 11}
        canReleaseToCast={(objectId) => objectId === 11}
        onReleaseToCast={onReleaseToCast}
      />,
    );
    const hand = screen.getByTestId("hand");
    const first = screen.getByTestId("card-11");
    hand.getBoundingClientRect = () => rect(0, 200);
    first.getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 16,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));

    fireEvent.pointerMove(hand, {
      clientX: 52,
      clientY: 10,
      isPrimary: true,
      pointerId: 16,
      pointerType: "touch",
    });
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({
      phase: "drag",
      castReady: true,
    });

    fireEvent.pointerMove(hand, {
      clientX: 52,
      clientY: 90,
      isPrimary: true,
      pointerId: 16,
      pointerType: "touch",
    });
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({
      phase: "drag",
      castReady: false,
    });

    // Arm it again, then release back near the hand without a final move event.
    // The pointerup coordinates must be authoritative rather than the stale
    // gold state from the preceding pointermove.
    fireEvent.pointerMove(hand, {
      clientX: 52,
      clientY: 10,
      isPrimary: true,
      pointerId: 16,
      pointerType: "touch",
    });
    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 52,
      clientY: 90,
      isPrimary: true,
      pointerId: 16,
      pointerType: "touch",
    });

    expect(onReleaseToCast).not.toHaveBeenCalled();
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ phase: "return", offsetY: -10, castReady: false });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it("holds auto-pass while the mobile gesture is live and releases it after", () => {
    vi.useFakeTimers();
    render(
      <ScrubHarness
        onOpen={vi.fn()}
        isPlayable={(objectId) => objectId === 11}
        canReleaseToCast={(objectId) => objectId === 11}
      />,
    );
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);

    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 20,
      pointerType: "touch",
    });
    // Before the hold completes there is no card gesture yet.
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    act(() => vi.advanceTimersByTime(400));
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 52,
      clientY: 10,
      isPrimary: true,
      pointerId: 20,
      pointerType: "touch",
    });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it("never casts on pointercancel and releases the auto-pass hold", () => {
    vi.useFakeTimers();
    const onReleaseToCast = vi.fn();
    const onOpen = vi.fn();
    render(
      <ScrubHarness
        onOpen={onOpen}
        isPlayable={(objectId) => objectId === 11}
        canReleaseToCast={(objectId) => objectId === 11}
        onReleaseToCast={onReleaseToCast}
      />,
    );
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 21,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    fireEvent.pointerMove(hand, {
      clientX: 52,
      clientY: 10,
      isPrimary: true,
      pointerId: 21,
      pointerType: "touch",
    });
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ castReady: true });

    fireEvent.pointerCancel(hand, {
      clientX: 52,
      clientY: 10,
      isPrimary: true,
      pointerId: 21,
      pointerType: "touch",
    });

    expect(onReleaseToCast).not.toHaveBeenCalled();
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ phase: "return", refused: false, castReady: false });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    // The cancelled gesture's synthetic click is swallowed, not treated as a tap.
    fireEvent.click(hand);
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("cancels a held scrub on a second pointerdown", () => {
    vi.useFakeTimers();
    const onReleaseToCast = vi.fn();
    render(
      <ScrubHarness
        onOpen={vi.fn()}
        isPlayable={() => true}
        canReleaseToCast={() => true}
        onReleaseToCast={onReleaseToCast}
      />,
    );
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 31,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    expect(useUiStore.getState().mobileHandGesture).not.toBeNull();

    // The second contact takes the gesture away: the first finger's later
    // release must not act.
    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 30,
      isPrimary: false,
      pointerId: 32,
      pointerType: "touch",
    });
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);

    fireEvent.pointerMove(hand, { clientX: 40, clientY: 10, isPrimary: true, pointerId: 31, pointerType: "touch" });
    fireEvent.pointerUp(hand, { button: 0, clientX: 40, clientY: 10, isPrimary: true, pointerId: 31, pointerType: "touch" });
    expect(onReleaseToCast).not.toHaveBeenCalled();
  });

  it("cancels a held scrub when the tab hides, without swallowing the next tap", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    render(<ScrubHarness onOpen={onOpen} />);
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 33,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    expect(useUiStore.getState().mobileHandGesture).not.toBeNull();

    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    Object.defineProperty(document, "hidden", { configurable: true, value: false });

    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    fireEvent.click(hand);
    expect(onOpen).toHaveBeenCalledOnce();
  });

  it("cancels a held scrub when an undo begins", () => {
    vi.useFakeTimers();
    render(<ScrubHarness onOpen={vi.fn()} />);
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 34,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    expect(useUiStore.getState().mobileHandGesture).not.toBeNull();

    act(() => useGameStore.setState({ pendingUndoId: 7 }));
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
  });

  it.each(["applied", "refused"] as const)("samples the pointerup pose without the drop outline until a %s cast settles", async (status) => {
    vi.useFakeTimers();
    const useActualCardCarry = cardCarry.useCardCarry;
    const sample = vi.fn<CardCarry["sample"]>();
    vi.spyOn(cardCarry, "useCardCarry").mockImplementation(function useObservedCardCarry(...args) {
      return { ...useActualCardCarry(...args), sample };
    });
    if (status === "refused") {
      returnMotion.shake.mockReturnValueOnce(deferredMotion());
      returnMotion.glide.mockResolvedValueOnce(undefined);
    }
    let settle!: (outcome: DispatchOutcome) => void;
    const submission = new Promise<DispatchOutcome>((resolve) => {
      settle = resolve;
    });
    const onReleaseToCast = vi.fn(() => submission);
    render(
      <>
        <div data-testid="drop-surface" data-play-surface />
        <ScrubHarness
          onOpen={vi.fn()}
          isPlayable={() => true}
          canReleaseToCast={() => true}
          onReleaseToCast={onReleaseToCast}
        />
        <HeldFace />
      </>,
    );
    const surface = screen.getByTestId("drop-surface");
    surface.getBoundingClientRect = () => new DOMRect(0, 0, 200, 40);
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 35,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    fireEvent.pointerMove(hand, { clientX: 52, clientY: 10, isPrimary: true, pointerId: 35, pointerType: "touch" });
    expect(surface).toHaveAttribute("data-play-drag-over");
    const face = document.querySelector<HTMLElement>("[data-mobile-held-card]")!;
    const { left, top } = face.style;
    sample.mockClear();
    // WebKit can report a new final coordinate only on pointerup.
    fireEvent.pointerUp(hand, { button: 0, clientX: 70, clientY: 4, isPrimary: true, pointerId: 35, pointerType: "touch" });

    expect(onReleaseToCast).toHaveBeenCalledWith(11);
    expect(sample).toHaveBeenCalledExactlyOnceWith({ x: 30, y: -96 }, { x: 70, y: 4 });
    expect(surface).not.toHaveAttribute("data-play-drag-over");
    expect(face).toHaveStyle({ left: `${parseFloat(left) + 18}px`, top: `${parseFloat(top) - 6}px` });
    expect(face).toHaveAttribute("data-mobile-held-card-state", "cast-ready");
    expect(face).toBeInTheDocument();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    await act(async () => {
      settle(status === "applied" ? { status } : { status, error: new Error("Action refused") });
      await submission;
      await Promise.resolve();
    });
    if (status === "applied") expect(useUiStore.getState().mobileHandGesture).toBeNull();
    else expect(useUiStore.getState().mobileHandGesture).toMatchObject({
      phase: "return", castReady: false, refused: true,
    });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it.each(["undo", "takeback", "session", "unmount"] as const)(
    "drops a released pose on %s instead of bringing it back when dispatch is superseded",
    async (boundary) => {
      vi.useFakeTimers();
      let settle!: (outcome: DispatchOutcome) => void;
      const submission = new Promise<DispatchOutcome>((resolve) => { settle = resolve; });
      const { unmount } = render(
        <ScrubHarness
          onOpen={vi.fn()}
          isPlayable={() => true}
          canReleaseToCast={() => true}
          onReleaseToCast={() => submission}
        />,
      );
      const hand = screen.getByTestId("hand");
      hand.getBoundingClientRect = () => rect(0, 200);
      screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);
      const contact = { pointerId: 35, pointerType: "touch", isPrimary: true, button: 0, clientX: 40, clientY: 100 };
      fireEvent.pointerDown(hand, contact);
      act(() => vi.advanceTimersByTime(400));
      fireEvent.pointerMove(hand, { ...contact, clientY: 10 });
      fireEvent.pointerUp(hand, { ...contact, clientY: 10 });
      expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 11, phase: "submitted" });
      expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

      act(() => {
        switch (boundary) {
          case "undo":
            useGameStore.setState({ pendingUndoId: 7 });
            useGameStore.setState({ pendingUndoId: null });
            break;
          case "takeback":
            useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 }));
            break;
          case "session":
            useGameStore.setState((s) => ({ gameSessionGeneration: s.gameSessionGeneration + 1 }));
            break;
          case "unmount":
            unmount();
            break;
        }
      });
      expect(useUiStore.getState().mobileHandGesture).toBeNull();
      expect(isCardGestureHeld(useUiStore.getState())).toBe(false);

      await act(async () => {
        settle({ status: "superseded", cause: "abandoned" });
        await submission;
      });
      expect(useUiStore.getState().mobileHandGesture).toBeNull();
      expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    },
  );

  it.each(["unoffered", "ineligible", "refused", "rejected"] as const)(
    "keeps a %s release through the refusal glide and blocks wing hover until it ends",
    async (reason) => {
      vi.useFakeTimers();
      const onReleaseToCast = vi.fn(async (): Promise<DispatchOutcome> => {
        const error = new Error("Action rejected");
        if (reason === "rejected") throw error;
        return { status: "refused", error };
      });
      const submitted = reason === "refused" || reason === "rejected";
      render(
        <ScrubHarness
          onOpen={vi.fn()}
          isPlayable={() => reason !== "unoffered"}
          canReleaseToCast={() => submitted}
          onReleaseToCast={onReleaseToCast}
        />,
      );

      const release = liftHeldCard();
      await act(async () => { release(); });
      expect(onReleaseToCast).toHaveBeenCalledTimes(submitted ? 1 : 0);
      expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
      expect(useUiStore.getState().mobileHandGesture).toMatchObject({
        objectId: 11, phase: "return", castReady: false, refused: true,
      });
      act(() => vi.advanceTimersByTime(REFUSAL_RETURN_MS));
      expect(useUiStore.getState().mobileHandGesture?.refused).toBe(true);
      const wing = screen.getByTestId("zone-wing");
      const { cardPreviewHoverDelayMs } = usePreferencesStore.getState();
      usePreferencesStore.setState({ cardPreviewHoverDelayMs: 0 });
      try {
        fireEvent.mouseEnter(wing);
        expect(useUiStore.getState().inspectedObjectId).toBeNull();
        finishRenderedReturn();
        expect(useUiStore.getState().mobileHandGesture).toBeNull();
        fireEvent.mouseLeave(wing);
        fireEvent.mouseEnter(wing);
        expect(useUiStore.getState().inspectedObjectId).toBe(13);
      } finally {
        usePreferencesStore.setState({ cardPreviewHoverDelayMs });
      }
    },
  );

  it("keeps a delayed rendered refusal through its own shake and glide, then allows hover", async () => {
    vi.useFakeTimers();
    const shake = deferredMotion();
    const glide = deferredMotion();
    returnMotion.shake.mockReturnValueOnce(shake);
    returnMotion.glide.mockReturnValueOnce(glide.promise);
    const onOpen = vi.fn();
    const { rerender } = render(<><ScrubHarness onOpen={onOpen} /><HeldFace rendered={false} /></>);
    liftHeldCard()();

    // The portal has not committed yet. The release's nominal deadline is not the end of its motion.
    act(() => vi.advanceTimersByTime(REFUSAL_RETURN_MS));
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ phase: "return", refused: true });
    rerender(<><ScrubHarness onOpen={onOpen} /><HeldFace /></>);
    const portal = document.querySelector('[data-mobile-held-card-state="refused"]');
    expect(portal).toBeInTheDocument();
    expect(returnMotion.shake).toHaveBeenCalledOnce();
    expect(returnMotion.glide).not.toHaveBeenCalled();
    // A late shake cannot spend the fade: the edge is still whole.
    await act(async () => { await vi.advanceTimersByTimeAsync(REFUSAL_RETURN_MS + 60); });
    expect(portal!.querySelector<HTMLElement>("[data-card-carry] > div")?.style.boxShadow).toBe(UNPLAYABLE_ROSE_SHADOW);
    expect(fadeUnplayableRose).not.toHaveBeenCalled();

    await act(async () => { shake.finish(); });
    expect(returnMotion.glide).toHaveBeenCalledOnce();
    expect(fadeUnplayableRose).toHaveBeenCalledExactlyOnceWith(expect.anything(), UNPLAYABLE_GLIDE_MS);
    act(() => vi.advanceTimersByTime(UNPLAYABLE_GLIDE_MS));
    expect(portal).toBeInTheDocument();
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(1);

    await act(async () => { glide.finish(); });
    expect(portal).not.toBeInTheDocument();
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    expect(useUiStore.getState().inspectedObjectId).toBe(13);
  });

  it("ignores a replaced return's late completion and bounds a stalled replacement glide", async () => {
    vi.useFakeTimers();
    const first = deferredMotion();
    returnMotion.shake.mockImplementation(() => ({ promise: Promise.resolve(), stop: vi.fn() }));
    returnMotion.glide.mockReturnValueOnce(first.promise).mockReturnValueOnce(deferredMotion().promise);
    render(<><ScrubHarness onOpen={vi.fn()} /><HeldFace /></>);
    await act(async () => { liftHeldCard()(); });
    expect(returnMotion.glide).toHaveBeenCalledOnce();

    await act(async () => { liftHeldCard(120, 9)(); });
    expect(returnMotion.glide).toHaveBeenCalledTimes(2);
    const [secondOwner] = useUiStore.getState().cardReturnPreviewOwners;
    expect(secondOwner).toBeDefined();
    await act(async () => { first.finish(); });
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 12, refused: true });
    expect(useUiStore.getState().cardReturnPreviewOwners).toEqual(new Set([secondOwner]));

    act(() => vi.advanceTimersByTime(UNPLAYABLE_GLIDE_MS + RETURN_SETTLE_FALLBACK_MS));
    expect(document.querySelector("[data-mobile-held-card]")).toBeNull();
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
  });

  it("unblocks inspections when an outside dismissal removes the rendered return", () => {
    vi.useFakeTimers();
    returnMotion.shake.mockReturnValueOnce(deferredMotion());
    render(<><ScrubHarness onOpen={vi.fn()} /><HeldFace /></>);
    liftHeldCard()();
    expect(document.querySelector('[data-mobile-held-card-state="refused"]')).toBeInTheDocument();

    act(() => useUiStore.getState().dismissPreview());
    expect(document.querySelector("[data-mobile-held-card]")).toBeNull();
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    expect(useUiStore.getState().inspectedObjectId).toBe(13);
  });

  it.each(["speed zero", "reduced motion"])("keeps the 450ms static cue at %s", (mode) => {
    vi.useFakeTimers();
    const { animationSpeedMultiplier } = usePreferencesStore.getState();
    returnMotion.reduced = mode === "reduced motion";
    usePreferencesStore.setState({ animationSpeedMultiplier: mode === "speed zero" ? 0 : 1 });
    returnMotion.glide.mockResolvedValueOnce(undefined);
    try {
      render(<><ScrubHarness onOpen={vi.fn()} /><HeldFace /></>);
      liftHeldCard()();
      act(() => vi.advanceTimersByTime(UNPLAYABLE_GLIDE_MS - 1));
      expect(document.querySelector('[data-mobile-held-card-state="refused"]')).toBeInTheDocument();
      expect(returnMotion.shake).not.toHaveBeenCalled();
      act(() => vi.advanceTimersByTime(1));
      expect(document.querySelector("[data-mobile-held-card]")).toBeNull();
      expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier });
    }
  });

  it("skips the refusal glide when the hand is disabled before the cast settles", async () => {
    vi.useFakeTimers();
    const { props, refuse } = deferredRefusal();
    const { rerender } = render(<ScrubHarness {...props} />);

    liftHeldCard()();
    expect(props.onReleaseToCast).toHaveBeenCalledWith(11);
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 11, castReady: true });

    rerender(<ScrubHarness {...props} enabled={false} />);
    // The overlay goes with the surface at once; the submission's hold stays tied to its outcome.
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    await refuse();

    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    expect(useUiStore.getState().inspectedObjectId).toBe(13);
  });

  it("does not revive a pose cleared before a breakpoint crossing when the old cast refuses", async () => {
    vi.useFakeTimers();
    const { props, refuse } = deferredRefusal();
    const { rerender } = render(<ScrubHarness {...props} />);

    liftHeldCard()();
    act(() => useUiStore.getState().setMobileHandGesture(null));
    rerender(<ScrubHarness {...props} enabled={false} />);
    rerender(<ScrubHarness {...props} />);
    await refuse();

    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it("immediately releases an active refusal glide's preview suppression when the hand is disabled", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    const { rerender } = render(<ScrubHarness onOpen={onOpen} />);

    liftHeldCard()();
    expect(useUiStore.getState().mobileHandGesture?.refused).toBe(true);
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(1);

    rerender(<ScrubHarness onOpen={onOpen} enabled={false} />);
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
  });

  it("keeps a sticky battlefield inspection through a deferred refusal glide and discards hover", async () => {
    vi.useFakeTimers();
    const { props, refuse } = deferredRefusal();
    render(<ScrubHarness {...props} />);
    const battlefieldId = 42;
    const stickyInspection = { inspectedObjectId: battlefieldId, previewSticky: true };

    liftHeldCard()();
    expect(props.onReleaseToCast).toHaveBeenCalledWith(11);
    act(() => useUiStore.getState().inspectObjectSticky(battlefieldId));
    await refuse();

    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(1);
    expect(useUiStore.getState()).toMatchObject(stickyInspection);
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    expect(useUiStore.getState()).toMatchObject(stickyInspection);

    finishRenderedReturn();
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    expect(useUiStore.getState()).toMatchObject(stickyInspection);
  });

  it("shows an explicit inspection after the glide when a hover over another card followed it", async () => {
    vi.useFakeTimers();
    const { props, refuse } = deferredRefusal();
    render(<ScrubHarness {...props} />);
    const explicit = { inspectedObjectId: 42, previewSticky: true };

    liftHeldCard()();
    expect(props.onReleaseToCast).toHaveBeenCalledWith(11);
    act(() => useUiStore.getState().inspectObjectSticky(42));
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    expect(useUiStore.getState().inspectedObjectId).toBe(13);
    await refuse();

    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(1);
    expect(useUiStore.getState()).toMatchObject(explicit);
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    expect(useUiStore.getState()).toMatchObject(explicit);
    finishRenderedReturn();
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    expect(useUiStore.getState()).toMatchObject(explicit);
  });

  it("shows an explicit inspection after the glide when a hover came and went", async () => {
    vi.useFakeTimers();
    const { props, refuse } = deferredRefusal();
    render(<ScrubHarness {...props} />);

    liftHeldCard()();
    act(() => useUiStore.getState().inspectObjectSticky(42));
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    act(() => useUiStore.getState().inspectObject(null));
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    await refuse();

    expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewSticky: true });
  });

  it("forgets an explicit inspection the player dismissed before the refusal", async () => {
    vi.useFakeTimers();
    const { props, refuse } = deferredRefusal();
    render(<ScrubHarness {...props} />);

    liftHeldCard()();
    act(() => useUiStore.getState().inspectObjectSticky(42));
    act(() => useUiStore.getState().dismissPreview());
    await refuse();

    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("removes the held pose and the suppression together when the hand is disabled mid-glide", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    const { rerender } = render(<ScrubHarness onOpen={onOpen} />);

    liftHeldCard()();
    expect(useUiStore.getState().mobileHandGesture?.refused).toBe(true);

    rerender(<ScrubHarness onOpen={onOpen} enabled={false} />);
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    expect(useUiStore.getState().inspectedObjectId).toBe(13);

    // The old return must not clear a pose from a hand that came back.
    rerender(<ScrubHarness onOpen={onOpen} />);
    const release = liftHeldCard(120, 9);
    act(() => vi.advanceTimersByTime(REFUSAL_RETURN_MS));
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 12, phase: "drag" });
    release();
  });

  it("acquires the held card at the hold boundary while a refusal holds previews back, and shows its preview when the refusal ends", () => {
    vi.useFakeTimers();
    render(<ScrubHarness onOpen={vi.fn()} />);
    act(() => useUiStore.getState().suppressCardReturnPreview("other-surface-refusal"));

    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);
    screen.getByTestId("card-12").getBoundingClientRect = () => rect(70, 170);
    const contact = { button: 0, clientX: 40, clientY: 100, isPrimary: true, pointerId: 8, pointerType: "touch" };
    fireEvent.pointerDown(hand, contact);
    act(() => vi.advanceTimersByTime(400));
    // The card is held at the normal boundary; only its preview waits.
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 11, phase: "preview" });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    expect(useUiStore.getState().previewOwner).toBe(hoverOwner(11));
    expect(useUiStore.getState().restoredInspection).toBe(true);

    act(() => useUiStore.getState().releaseCardReturnPreview("other-surface-refusal"));
    expect(useUiStore.getState().inspectedObjectId).toBe(11);
    fireEvent.pointerUp(hand, contact);
  });

  it("plays the held card released above the line while another surface's refusal is still active", () => {
    vi.useFakeTimers();
    const onReleaseToCast = vi.fn();
    render(<ScrubHarness onOpen={vi.fn()} isPlayable={() => true} canReleaseToCast={() => true} onReleaseToCast={onReleaseToCast} />);
    act(() => useUiStore.getState().suppressCardReturnPreview("other-surface-refusal"));

    const release = liftHeldCard(40, 8);
    release();
    expect(onReleaseToCast).toHaveBeenCalledWith(11);
    act(() => useUiStore.getState().releaseCardReturnPreview("other-surface-refusal"));
    // Released: the held card's request is gone, and does not come back with the refusal's end.
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("clears a hover-only preview when a deferred cast refusal starts the glide", async () => {
    vi.useFakeTimers();
    const { props, refuse } = deferredRefusal();
    render(<ScrubHarness {...props} />);

    liftHeldCard()();
    expect(props.onReleaseToCast).toHaveBeenCalledWith(11);
    fireEvent.mouseEnter(screen.getByTestId("zone-wing"));
    expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 13, previewSticky: false });

    await refuse();

    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(1);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("does not let the refusal glide clear a newer held pose", () => {
    vi.useFakeTimers();
    render(<ScrubHarness onOpen={vi.fn()} />);
    liftHeldCard()();
    expect(useUiStore.getState().mobileHandGesture?.refused).toBe(true);

    const release = liftHeldCard(120, 9);
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 12, phase: "drag" });
    act(() => vi.advanceTimersByTime(REFUSAL_RETURN_MS));
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 12, phase: "drag" });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    release();
  });

  it("releases the previous glide when a new scrub starts without clearing the new glide on late completion", () => {
    vi.useFakeTimers();
    render(<ScrubHarness onOpen={vi.fn()} />);
    liftHeldCard()();
    const [firstOwner] = useUiStore.getState().cardReturnPreviewOwners;
    const completeFirst = useUiStore.getState().mobileHandGesture?.completeReturn;
    expect(firstOwner).toBeDefined();
    expect(completeFirst).toBeDefined();

    const release = liftHeldCard(120, 9);
    expect(useUiStore.getState().inspectedObjectId).toBe(12);
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    release();
    const [secondOwner] = useUiStore.getState().cardReturnPreviewOwners;
    expect(secondOwner).toBeDefined();
    expect(secondOwner).not.toBe(firstOwner);

    act(() => completeFirst?.());
    expect(useUiStore.getState().cardReturnPreviewOwners).toEqual(new Set([secondOwner]));
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 12, refused: true });
    finishRenderedReturn();
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
  });

  it("releases only the scrub's glide suppression when the hand unmounts", () => {
    vi.useFakeTimers();
    const { unmount } = render(<ScrubHarness onOpen={vi.fn()} />);
    liftHeldCard()();
    const [scrubOwner] = useUiStore.getState().cardReturnPreviewOwners;
    expect(scrubOwner).toBeDefined();

    act(() => useUiStore.getState().suppressCardReturnPreview("another-return"));
    unmount();
    expect(useUiStore.getState().cardReturnPreviewOwners).toEqual(new Set(["another-return"]));
    act(() => vi.advanceTimersByTime(REFUSAL_RETURN_MS));
    expect(useUiStore.getState().cardReturnPreviewOwners).toEqual(new Set(["another-return"]));
  });

  it("cancels a held scrub when a second contact lands outside the hand", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    const onReleaseToCast = vi.fn();
    render(
      <ScrubHarness
        onOpen={onOpen}
        isPlayable={() => true}
        canReleaseToCast={() => true}
        onReleaseToCast={onReleaseToCast}
      />,
    );
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 40,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    expect(useUiStore.getState().mobileHandGesture).not.toBeNull();

    // A second finger on the battlefield never reaches the hand's own
    // pointerdown handler.
    fireEvent.pointerDown(document.body, {
      button: 0,
      clientX: 900,
      clientY: 700,
      isPrimary: false,
      pointerId: 41,
      pointerType: "touch",
    });

    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);

    // The captured primary's release now acts on nothing.
    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 52,
      clientY: 10,
      isPrimary: true,
      pointerId: 40,
      pointerType: "touch",
    });
    expect(onReleaseToCast).not.toHaveBeenCalled();
  });

  it("keeps a newer gesture's pose and hold when an older cast settles", async () => {
    vi.useFakeTimers();
    let settleA!: () => void;
    const pendingA = new Promise<void>((resolve) => {
      settleA = resolve;
    });
    const onReleaseToCast = vi.fn(() => pendingA);
    render(
      <ScrubHarness
        onOpen={vi.fn()}
        isPlayable={() => true}
        canReleaseToCast={() => true}
        onReleaseToCast={onReleaseToCast}
      />,
    );
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);
    screen.getByTestId("card-12").getBoundingClientRect = () => rect(70, 170);

    // A: hold card 11, cast it, and leave the submission in flight.
    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 42,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    fireEvent.pointerMove(hand, { clientX: 52, clientY: 10, isPrimary: true, pointerId: 42, pointerType: "touch" });
    fireEvent.pointerUp(hand, { button: 0, clientX: 52, clientY: 10, isPrimary: true, pointerId: 42, pointerType: "touch" });
    expect(onReleaseToCast).toHaveBeenCalledWith(11);
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    // B: a new gesture starts while A is still in flight. It owns a newer
    // generation and a newer hold owner.
    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 120,
      clientY: 100,
      isPrimary: true,
      pointerId: 43,
      pointerType: "touch",
    });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    act(() => vi.advanceTimersByTime(400));
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 12 });

    // A settles: B's pose and hold are B's own and must survive.
    await act(async () => {
      settleA();
      await pendingA;
      await Promise.resolve();
    });
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: 12 });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    fireEvent.pointerUp(hand, { button: 0, clientX: 120, clientY: 100, isPrimary: true, pointerId: 43, pointerType: "touch" });
    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it("keeps a pending cast's hold after a newer held gesture ends", async () => {
    vi.useFakeTimers();
    let settleA!: () => void;
    const pendingA = new Promise<void>((resolve) => {
      settleA = resolve;
    });
    const onReleaseToCast = vi.fn(() => pendingA);
    render(
      <ScrubHarness
        onOpen={vi.fn()}
        isPlayable={() => true}
        canReleaseToCast={() => true}
        onReleaseToCast={onReleaseToCast}
      />,
    );
    const hand = screen.getByTestId("hand");
    hand.getBoundingClientRect = () => rect(0, 200);
    screen.getByTestId("card-11").getBoundingClientRect = () => rect(0, 100);
    screen.getByTestId("card-12").getBoundingClientRect = () => rect(70, 170);

    // A: cast card 11; the submission stays in flight.
    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 44,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    fireEvent.pointerMove(hand, { clientX: 52, clientY: 10, isPrimary: true, pointerId: 44, pointerType: "touch" });
    fireEvent.pointerUp(hand, { button: 0, clientX: 52, clientY: 10, isPrimary: true, pointerId: 44, pointerType: "touch" });

    // B: hold card 12 and release it before A settles.
    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 120,
      clientY: 100,
      isPrimary: true,
      pointerId: 45,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    fireEvent.pointerUp(hand, { button: 0, clientX: 120, clientY: 100, isPrimary: true, pointerId: 45, pointerType: "touch" });

    expect(useUiStore.getState().mobileHandGesture).toBeNull();
    // B ended, but A's in-flight submission still owns the auto-pass hold.
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    await act(async () => {
      settleA();
      await pendingA;
      await Promise.resolve();
    });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it("keeps a short tap available for opening the hand drawer", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    render(<ScrubHarness onOpen={onOpen} />);
    const hand = screen.getByTestId("hand");

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 8,
      pointerType: "touch",
    });
    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 8,
      pointerType: "touch",
    });
    fireEvent.click(hand);

    expect(onOpen).toHaveBeenCalledOnce();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("claims native touch movement on the hand without consuming a short tap", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    render(<ScrubHarness onOpen={onOpen} />);
    const hand = screen.getByTestId("hand");

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 40,
      clientY: 100,
      isPrimary: true,
      pointerId: 13,
      pointerType: "touch",
    });

    const touchMove = new Event("touchmove", { bubbles: true, cancelable: true });
    hand.dispatchEvent(touchMove);
    expect(touchMove.defaultPrevented).toBe(true);

    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 42,
      clientY: 100,
      isPrimary: true,
      pointerId: 13,
      pointerType: "touch",
    });
    fireEvent.click(hand);

    expect(onOpen).toHaveBeenCalledOnce();
  });

  it("does not consume a long tap that starts outside a card", () => {
    vi.useFakeTimers();
    const onOpen = vi.fn();
    render(<ScrubHarness onOpen={onOpen} />);
    const hand = screen.getByTestId("hand");
    const first = screen.getByTestId("card-11");
    const second = screen.getByTestId("card-12");
    first.getBoundingClientRect = () => rect(0, 100);
    second.getBoundingClientRect = () => rect(70, 170);

    fireEvent.pointerDown(hand, {
      button: 0,
      clientX: 240,
      clientY: 100,
      isPrimary: true,
      pointerId: 9,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(400));
    fireEvent.pointerUp(hand, {
      button: 0,
      clientX: 240,
      clientY: 100,
      isPrimary: true,
      pointerId: 9,
      pointerType: "touch",
    });
    fireEvent.click(hand);

    expect(onOpen).toHaveBeenCalledOnce();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });
});
