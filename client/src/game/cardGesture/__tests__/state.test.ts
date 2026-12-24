import { describe, expect, it } from "vitest";

import {
  CARD_GESTURE_IDLE,
  isCardGestureActive,
  isGestureCancelEvent,
  reduceCardGesture,
  type CardGestureState,
} from "../state";

function lift(): CardGestureState {
  return reduceCardGesture(CARD_GESTURE_IDLE, { type: "lift" });
}

describe("card gesture phase machine", () => {
  it("starts a fresh lift unless a gesture is already active", () => {
    const lifting = lift();
    expect(lifting).toEqual({ phase: "Lifting", armed: false });
    // The same pointer's repeated pan start is not a new gesture.
    expect(reduceCardGesture(lifting, { type: "lift" })).toBe(lifting);
    expect(isCardGestureActive(lifting.phase)).toBe(true);
    expect(isCardGestureActive(CARD_GESTURE_IDLE.phase)).toBe(false);
  });

  it("lets a newer lift supersede a submission or a return", () => {
    // The older release is still settling: the phase belongs to the new drag.
    const releasing = reduceCardGesture(lift(), { type: "release" });
    expect(reduceCardGesture(releasing, { type: "lift" }))
      .toEqual({ phase: "Lifting", armed: false });
    // The older card is still springing home.
    const cancelled = reduceCardGesture(lift(), { type: "cancel" });
    expect(reduceCardGesture(cancelled, { type: "lift" }))
      .toEqual({ phase: "Lifting", armed: false });
  });

  it("derives Armed from every sample, so the state toggles both ways", () => {
    const armed = reduceCardGesture(lift(), { type: "sample", armed: true });
    expect(armed).toEqual({ phase: "Armed", armed: true });
    // The pointer returned below the band: the card is no longer armed.
    const disarmed = reduceCardGesture(armed, { type: "sample", armed: false });
    expect(disarmed).toEqual({ phase: "Lifting", armed: false });
  });

  it("keeps one state object when a sample changes nothing", () => {
    const lifting = lift();
    expect(reduceCardGesture(lifting, { type: "sample", armed: false })).toBe(lifting);
  });

  it("releases only from an active phase and refuses cancel after the release", () => {
    const releasing = reduceCardGesture(
      reduceCardGesture(lift(), { type: "sample", armed: true }),
      { type: "release" },
    );
    expect(releasing).toEqual({ phase: "Releasing", armed: true });
    // An overlay opening or a prompt change after submission must not steal
    // the settlement's gesture.
    expect(reduceCardGesture(releasing, { type: "cancel" })).toBe(releasing);
    expect(reduceCardGesture(releasing, { type: "settle" })).toBe(CARD_GESTURE_IDLE);
  });

  it("cancels before release and settles a cancelled card back to Idle", () => {
    const cancelled = reduceCardGesture(lift(), { type: "cancel" });
    expect(cancelled).toEqual({ phase: "Cancelled", armed: false });
    expect(reduceCardGesture(cancelled, { type: "settle" })).toBe(CARD_GESTURE_IDLE);
    // A cancelled card cannot release anything.
    expect(reduceCardGesture(cancelled, { type: "release" })).toBe(cancelled);
  });

  it("does not cancel a gesture that never lifted", () => {
    expect(reduceCardGesture(CARD_GESTURE_IDLE, { type: "cancel" })).toBe(CARD_GESTURE_IDLE);
  });

  it("treats pointercancel and touchcancel as cancellations, never as a click", () => {
    expect(isGestureCancelEvent({ type: "pointercancel" })).toBe(true);
    expect(isGestureCancelEvent({ type: "touchcancel" })).toBe(true);
    expect(isGestureCancelEvent({ type: "pointerup" })).toBe(false);
    expect(isGestureCancelEvent(null)).toBe(false);
  });
});
