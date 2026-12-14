/**
 * The one card-gesture phase machine shared by every draggable card surface.
 *
 * A gesture is a small state machine with exactly one terminal outcome:
 *
 *   Idle -> Lifting <-> Armed -> Releasing -> Idle
 *   Lifting / Armed / Releasing -> Cancelled -> Idle
 *
 * `Armed` is DERIVED, never latched: the pointer's own source rule is
 * recomputed on every sample, so a card that leaves its arm band before release
 * is `Lifting` again and cannot cast.
 *
 * `Releasing` is terminal for cancellation. Once a release has submitted, an
 * overlay opening or a prompt change is the expected result of that submission,
 * so `cancel` must not steal the gesture from the settlement. The settlement
 * itself can start a `return` if the card is still on the surface.
 *
 * A newer pointer always supersedes an older gesture: `lift` starts a fresh
 * `Lifting` from `Releasing`, `Cancelled` or `Idle`. The superseded gesture's
 * settlement is the hook's business: each gesture has one owner token and only
 * the owning gesture settles or returns.
 *
 * The reducer is pure and owns no timers, no animation and no dispatch.
 */

export type CardPhase = "Idle" | "Lifting" | "Armed" | "Releasing" | "Cancelled";

export interface CardGestureState {
  readonly phase: CardPhase;
  /** Display-only: the source's arm rule held at the last pointer sample. */
  readonly armed: boolean;
}

export const CARD_GESTURE_IDLE: CardGestureState = Object.freeze({
  phase: "Idle" as const,
  armed: false,
});

export type CardGestureEvent =
  | { readonly type: "lift" }
  | { readonly type: "sample"; readonly armed: boolean }
  | { readonly type: "release" }
  | { readonly type: "return" }
  | { readonly type: "settle" }
  | { readonly type: "cancel" };

/** Phases in which the card is off its resting spot and may still be cancelled. */
export function isCardGestureActive(phase: CardPhase): boolean {
  return phase === "Lifting" || phase === "Armed";
}

/**
 * True for the browser events that mean "this gesture was taken away", never
 * "this gesture was released". Framer reports both through `onDragEnd`, which
 * is why the surface handlers must ask.
 */
export function isGestureCancelEvent(
  event: { readonly type: string } | null | undefined,
): boolean {
  if (event == null || typeof event.type !== "string") return false;
  return event.type === "pointercancel" || event.type === "touchcancel";
}

export function reduceCardGesture(
  state: CardGestureState,
  event: CardGestureEvent,
): CardGestureState {
  switch (event.type) {
    case "lift":
      return isCardGestureActive(state.phase)
        ? state
        : { phase: "Lifting", armed: false };
    case "sample": {
      if (!isCardGestureActive(state.phase)) return state;
      const phase: CardPhase = event.armed ? "Armed" : "Lifting";
      return state.phase === phase && state.armed === event.armed
        ? state
        : { phase, armed: event.armed };
    }
    case "release":
      return isCardGestureActive(state.phase)
        ? { phase: "Releasing", armed: state.armed }
        : state;
    case "settle":
      return state.phase === "Releasing" || state.phase === "Cancelled"
        ? CARD_GESTURE_IDLE
        : state;
    case "cancel":
    case "return":
      // Releasing is not cancellable: the submitted outcome owns the gesture.
      if (event.type === "cancel" && state.phase === "Releasing") return state;
      return state.phase === "Idle" || state.phase === "Cancelled"
        ? state
        : { phase: "Cancelled", armed: false };
  }
}
