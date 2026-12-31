/**
 * One drag gesture for every card surface.
 *
 * The hook owns the parts that must be identical everywhere:
 *
 * - the phase machine (`game/cardGesture/state.ts`), driven from Framer's pan;
 * - `pointercancel` and a second pointer never acting;
 * - one click swallowed per moved gesture;
 * - the return to the card's resting spot, replacing `dragSnapToOrigin` (whose
 *   return begins before `onDragEnd` can decide anything);
 * - an owner token on `uiStore`'s auto-pass hold from lift through a submitting
 *   release's settlement; only the gesture that claimed a token releases it;
 * - cancel sources the surface cannot see: undo, a session change, a prompt
 *   change, a hidden tab, an overlay and unmount.
 *
 * The surface keeps its own release rule (`decide`), its own submit action
 * (`commitPlay`/`commitReorder`) and its own resting and hover animation. The
 * hook never computes game legality and never chooses an action.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MouseEvent as ReactMouseEvent, PointerEvent as ReactPointerEvent, RefObject } from "react";
import { cancelFrame, frame, useAnimate, useDragControls, useIsPresent, useMotionValue, useReducedMotion, visualElementStore } from "framer-motion";
import type { DragControls, MotionValue, PanInfo, Transition } from "framer-motion";
import type { ObjectId } from "../adapter/types.ts";
import { clearReleaseOrigin, rememberReleaseFromElement } from "../animation/releaseOrigin.ts";

import type { CardCarry } from "../animation/cardCarry.ts";
import {
  fadeUnplayableRose,
  playUnplayableShake,
  UNPLAYABLE_GLIDE_EASE,
  UNPLAYABLE_GLIDE_MS,
  UNPLAYABLE_ROSE_MS,
  UNPLAYABLE_ROSE_SHADOW,
  UNPLAYABLE_SHAKE_MS,
} from "../animation/unplayableCard.ts";
import { markPlaySurface } from "../animation/playSurface.ts";
import { forgetReorderFlights, landReorder, startReorderFlight } from "./useRestingHover.ts";
import type { DispatchOutcome } from "../game/dispatch.ts";
import {
  CARD_GESTURE_IDLE,
  isCardGestureActive,
  isGestureCancelEvent,
  reduceCardGesture,
  type CardGestureEvent,
  type CardGestureState,
} from "../game/cardGesture/state.ts";
import {
  isCardArmed,
  movedPastPanStart,
  type CardGestureSource,
  type CardRelease,
  type GestureOffset,
} from "../game/cardGesture/release.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { newCardGestureHoldOwner, useUiStore } from "../stores/uiStore.ts";

const RETURN_STIFFNESS = 340;

/** The speed `x` has towards rest. A card let go while it still moves away, or that is home already, starts still.
 *  `limit`: the most speed per px still to go. */
function speedHome(element: HTMLElement | null, move: () => void, limit = Infinity): number {
  const x = element === null ? undefined : visualElementStore.get(element)?.getValue("x") as MotionValue<number> | undefined;
  const velocity = x?.getVelocity() ?? 0;
  move();
  const toGo = x?.get() ?? 0;
  return velocity * toGo < 0 ? Math.sign(velocity) * Math.min(Math.abs(velocity), limit * Math.abs(toGo)) : 0;
}

/** For each card surface, how to move a card that was let go and is not home yet. */
const letGoCards = new WeakMap<Element, (move: () => void) => boolean>();

/** `move` a card that was let go and is not home yet, and send it on its one way home from there.
 *  False, and nothing moves, for a card that is home or held. */
export function moveLetGoCard(card: Element, move: () => void): boolean {
  return letGoCards.get(card)?.(move) ?? false;
}

/** The spring that brings home a card that did not play. */
export const CARD_RETURN_TRANSITION: Transition = {
  type: "spring",
  stiffness: RETURN_STIFFNESS,
  damping: 31,
  mass: 1,
};

export interface CardGestureReleaseContext {
  /** Pointer offset from the grab point (Framer's `info.offset`). */
  readonly offset: GestureOffset;
  /** Release point in client coordinates. */
  readonly point: { readonly x: number; readonly y: number };
}

export interface CardGestureOptions {
  readonly objectId?: ObjectId;
  readonly source: CardGestureSource;
  /** Framer's `drag` gate: whether this surface can start a gesture at all. */
  readonly draggable: boolean;
  /** An overlay owns the board; a gesture already active must not send. */
  readonly disabled?: boolean;
  /** Engine-offered action; decoration only, never a dispatch gate. */
  readonly playable?: boolean;
  readonly carry?: Pick<CardCarry, "begin" | "sample" | "holdForReturn" | "release">;
  /** The card's resting transform y, read at release for the return. */
  readonly restY: () => number;
  /** The surface's once-per-release decision. */
  readonly decide: (context: CardGestureReleaseContext) => CardRelease;
  /** The surface's submit action, with its settlement. `null` = the release
   *  opened the surface's own next step (the hand's choice prompt). */
  readonly commitPlay: () => Promise<DispatchOutcome | null>;
  /** The hand's reorder commit (the gesture ends at once). Whether it changed the order. */
  readonly commitReorder?: (point: CardGestureReleaseContext["point"]) => boolean;
  /** The surface's own per-sample work (drop arrow, foil tilt). */
  readonly onSample?: (info: PanInfo) => void;
  /** A gesture has lifted. */
  readonly onLift?: () => void;
  /** The pointer was released, before the release decision commits anything. */
  readonly onRelease?: () => void;
  /** The gesture was taken away before its release: clear what the lift started. */
  readonly onCancel?: () => void;
}

interface CardGestureSurfaceProps {
  readonly drag: boolean;
  readonly dragControls: DragControls;
  readonly dragConstraints: false;
  readonly dragElastic: 0;
  readonly dragMomentum: false;
  readonly dragSnapToOrigin: false;
  readonly onPointerDownCapture: (event: ReactPointerEvent<HTMLElement>) => void;
  readonly onClickCapture: (event: ReactMouseEvent<HTMLElement>) => void;
  readonly onDoubleClickCapture: (event: ReactMouseEvent<HTMLElement>) => void;
  readonly onDragStart: (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;
  readonly onDrag: (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;
  readonly onDragEnd: (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;
}

export interface CardGestureBindings<T extends HTMLElement = HTMLElement> {
  /** Attach to the motion element; the hook's return animates this node. */
  readonly scope: RefObject<T | null>;
  /** Spread on the motion element. */
  readonly surface: CardGestureSurfaceProps;
  readonly phase: CardGestureState["phase"];
  readonly armed: boolean;
  /** True from an ineligible release above the line until the glide home
   *  settles; the surface keeps its rose refusal edge visible. */
  readonly refusing: boolean;
  /** The fading release edge, or "" when the rose cue is held whole or off. "" is applied as a
   *  style: Motion keeps the last value of a style key that is merely dropped, which would leave
   *  the faded shadow on the card over its own rings. */
  readonly roseShadow: MotionValue<string> | "";
}

interface CardGesture {
  /** The owner of this gesture's auto-pass hold and any refusal suppression. */
  readonly owner: string;
  readonly press: CardPress | null;
  /** The primary pointer that started the gesture; a second one cancels it. */
  readonly pointerId: number | null;
  submitting: boolean;
  /** The return animation or static refusal hold, while it is still running. */
  returnAnimation: { stop?: () => void } | null;
  /** It dropped the card in a new place, which a refused order takes back. */
  reordered?: boolean;
  /** The resting y a reordered card is on its way to. */
  homeY?: number;
  /** Set when a refusal ran without motion: a resumed return keeps its static cue. */
  staticRefusal: boolean;
  /** The preview request count at the release: a later request is deliberate. */
  releaseMark: number;
  /** A finger was holding some other card's view when this one lifted. */
  heldElsewhere: boolean;
}

/** The returning card is at rest, or another gesture took it over: previews and hover may show again. */
function endReturn(owner: string): void {
  useUiStore.getState().releaseCardReturnPreview(owner);
  landReorder(owner);
}

interface CardPress {
  readonly pointerId: number;
  readonly pointerType: string;
  readonly pausedReturn: CardGesture | null;
  down: boolean;
  cancelled: boolean;
}

function stopReturn(gesture: CardGesture) {
  const animation = gesture.returnAnimation;
  // Invalidate completion before stopping: the same gesture may resume.
  gesture.returnAnimation = null;
  animation?.stop?.();
}

/** How long a reordered card's height may still take once the card stands over its slot. */
const RETURN_HEIGHT_MS = 250;

/** How long past an animation's own length a return may take to report that it ended. */
export const RETURN_SETTLE_FALLBACK_MS = 1500;

/**
 * Settle when the animation ends, or after `budgetMs` if it never reports it.
 * Motion does not settle the promise of an animation that a newer animation on
 * the same value (a click that selects the card, say) replaces mid-flight, and a
 * return that never settles would keep its preview suppression for good.
 */
export function settleWhenDone(animation: unknown, settle: () => void, budgetMs: number): () => void {
  let done = false;
  const cancel = () => {
    done = true;
    clearTimeout(timer);
  };
  const once = () => {
    if (done) return;
    cancel();
    settle();
  };
  const timer = setTimeout(once, budgetMs);
  void Promise.resolve(animation).then(once, once);
  return cancel;
}

function pointerIdOf(event: MouseEvent | TouchEvent | PointerEvent): number | null {
  if (!("pointerId" in event)) return null;
  const id = event.pointerId;
  return typeof id === "number" ? id : null;
}

function guardedPointer(guards: Set<number | true>, released: number | null, event: ReactMouseEvent<HTMLElement>) {
  if (guards.has(true)) return true;
  const id = pointerIdOf(event.nativeEvent);
  const pointer = id != null && id >= 0 ? id : released;
  if (pointer == null) return guards.values().next().value;
  return guards.has(pointer) ? pointer : undefined;
}

export function useCardGesture<T extends HTMLElement = HTMLElement>(
  options: CardGestureOptions,
): CardGestureBindings<T> {
  const [scope, animate] = useAnimate<T>();
  // Subscribed only to cancel a pan. Motion keeps its own listener, which is
  // what puts touch-action, user-select and draggable on the card.
  const dragControls = useDragControls();
  const [state, setState] = useState<CardGestureState>(CARD_GESTURE_IDLE);
  const [refusing, setRefusing] = useState(false);
  const [fadingRefusal, setFadingRefusal] = useState(false);
  const roseShadow = useMotionValue(UNPLAYABLE_ROSE_SHADOW);
  const shouldReduceMotion = useReducedMotion();
  // Speed is read at the release, not subscribed: one store subscription per fan
  // card would re-render every card on a preference change.
  const motionOff = useCallback(
    () =>
      shouldReduceMotion === true
      || !(usePreferencesStore.getState().animationSpeedMultiplier > 0),
    [shouldReduceMotion],
  );
  // False while the surface is playing its exit, i.e. the card has left.
  const isPresent = useIsPresent();
  const presentRef = useRef(isPresent);
  presentRef.current = isPresent;

  const stateRef = useRef<CardGestureState>(CARD_GESTURE_IDLE);
  /** A pointer gesture is live between its lift and its drag end. */
  const liveRef = useRef(false);
  const staleEndsRef = useRef(0);
  // Motion opens its pan session on pointerdown, before a card has lifted.
  const pressRef = useRef<CardPress | null>(null);
  /**
   * The gesture that owns the phase, the card's pose and the callbacks. A newer
   * lift replaces it, and from then on the older gesture's settlement owns
   * nothing but the auto-pass hold it claimed itself.
   */
  const gestureRef = useRef<CardGesture | null>(null);
  // Touch and mouse may each have a cancelled click in flight.
  const clickGuards = useRef(new Set<number | true>());
  const lastRelease = useRef<number | null>(null);
  // Each device can have one primary press. Replacing the active pan
  // does not mean the previous device has physically released its button.
  const pressedPointers = useRef(new Map<string, number>());
  // The browser can still emit dblclick after a blocked click.
  const blockedClickInSequenceRef = useRef(false);
  const movedRef = useRef(false);
  /** Every owner id this hook acquired and has not released yet. */
  const heldOwnersRef = useRef<Set<string>>(new Set());
  const mountedRef = useRef(true);
  const clearPlaySurface = useRef<() => void>(() => {});
  /** Latest option callbacks, so effects never re-subscribe per render. */
  const optionsRef = useRef(options);
  optionsRef.current = options;

  const apply = useCallback((event: CardGestureEvent): CardGestureState => {
    const next = reduceCardGesture(stateRef.current, event);
    if (next !== stateRef.current) {
      stateRef.current = next;
      setState(next);
    }
    return next;
  }, []);

  const acquireHold = useCallback((owner: string) => {
    heldOwnersRef.current.add(owner);
    useUiStore.getState().acquireCardGestureHold(owner, { hidesPreview: true });
  }, []);

  /** Release exactly the hold this owner claimed, never a neighbour's. */
  const endHold = useCallback((owner: string) => {
    if (!heldOwnersRef.current.delete(owner)) return;
    useUiStore.getState().releaseCardGestureHold(owner);
  }, []);

  const finish = useCallback((gesture: CardGesture) => {
    gesture.returnAnimation = null;
    if (gestureRef.current === gesture) {
      roseShadow.stop();
      setRefusing(false);
      apply({ type: "settle" });
      gestureRef.current = null;
    }
    endHold(gesture.owner);
    endReturn(gesture.owner);
  }, [apply, endHold, roseShadow]);

  /**
   * The refusal cue without motion: the pose snaps home and the rose edge stays
   * for as long as the click cue's. A press that pauses it and resumes starts
   * the same hold again rather than a spring.
   */
  const holdStaticRefusal = useCallback((gesture: CardGesture, element: T) => {
    gesture.staticRefusal = true;
    const home = animate(element, { x: 0, y: optionsRef.current.restY() }, { duration: 0 });
    const hold = {
      stop: () => {
        clearTimeout(timer);
        (home as unknown as { stop?: () => void }).stop?.();
      },
    };
    const timer = setTimeout(() => {
      if (gestureRef.current === gesture && gesture.returnAnimation === hold) finish(gesture);
    }, UNPLAYABLE_ROSE_MS);
    gesture.returnAnimation = hold;
  }, [animate, finish]);

  /** Start the owning gesture's way home. `velocityX`: the speed the card was let go with. */
  const glideHome = useCallback((gesture: CardGesture, velocityX?: number) => {
    optionsRef.current.carry?.release();
    const element = scope.current;
    if (element === null) {
      finish(gesture);
      return;
    }
    if (gesture.reordered) gesture.homeY = optionsRef.current.restY();
    if (gesture.staticRefusal) {
      holdStaticRefusal(gesture, element);
      return;
    }
    // A refusal resumed after a press: the fade ran on the clock while the card stood still, so
    // the edge is held whole for the rest of the way home instead.
    roseShadow.stop();
    setFadingRefusal(false);
    const animation = animate(
      element,
      { x: 0, y: optionsRef.current.restY() },
      motionOff()
        ? { duration: 0 }
        : {
            ...CARD_RETURN_TRANSITION,
            ...(gesture.reordered && {
              x: {
                ...CARD_RETURN_TRANSITION,
                ...(velocityX !== undefined && { velocity: velocityX }),
                // The pointer leaving a hovered card replaces the height of its way home, and Motion then never
                // reports the end. The hand's hover waits for that, so the height gets only a little longer.
                onComplete: () => settleWhenDone(animation, settle, RETURN_HEIGHT_MS),
              },
            }),
          },
    );
    gesture.returnAnimation = animation as unknown as { stop?: () => void };
    const settle = () => {
      if (gesture.returnAnimation === animation) finish(gesture);
    };
    settleWhenDone(animation, settle, RETURN_SETTLE_FALLBACK_MS);
  }, [animate, finish, holdStaticRefusal, motionOff, roseShadow, scope]);

  /**
   * Bring the card home. Only the gesture that owns the pose may animate it: an
   * older one arriving during a newer drag releases nothing but its own hold.
   * Resuming a paused refusal keeps its preview suppressed until settlement.
   */
  const returnToRest = useCallback((gesture: CardGesture, reordered?: { velocity: number }) => {
    // It passes under the pointer that let it go: the hand's own hover waits until it rests. Any other
    // preview, of a card on the board say, shows as ever.
    if ((reordered || gesture.reordered) && gestureRef.current === gesture) startReorderFlight(gesture.owner);
    // It starts a frame late, and the preview it was picked up from is still open: the carry keeps that hidden.
    if (reordered && gestureRef.current === gesture) optionsRef.current.carry?.holdForReturn();
    endHold(gesture.owner);
    if (gestureRef.current !== gesture) return;
    apply({ type: "return" });
    if (reordered) gesture.reordered = true;
    if (reordered && !motionOff()) {
      // The new order's work fills this frame. A movement started in it would be
      // well on its way by the first paint, so the card starts from the next one.
      const wait = { stop: () => cancelFrame(start) };
      const start = () => {
        if (gestureRef.current === gesture && gesture.returnAnimation === wait) glideHome(gesture, reordered.velocity);
      };
      gesture.returnAnimation = wait;
      frame.postRender(start);
      return;
    }
    glideHome(gesture);
  }, [apply, endHold, glideHome, motionOff]);

  // Every render: `restY` is a callback, and only a render can change what it reads.
  useLayoutEffect(() => {
    const gesture = gestureRef.current;
    if (!gesture?.returnAnimation || gesture.homeY === undefined || gesture.homeY === optionsRef.current.restY()) return;
    stopReturn(gesture);
    glideHome(gesture);
  });

  // A newer order can give a card another slot while it is still on its way.
  useLayoutEffect(() => {
    const element = scope.current;
    if (element === null) return;
    letGoCards.set(element, (move) => {
      const gesture = gestureRef.current;
      if (gesture === null || liveRef.current) return false;
      const returning = gesture.returnAnimation !== null;
      stopReturn(gesture);
      // The new slot can be close by: with more speed than this, the spring would carry the card past it.
      const velocity = speedHome(element, move, Math.sqrt(RETURN_STIFFNESS));
      // One caught, or whose play is not answered yet, starts home from here later.
      if (returning) returnToRest(gesture, { velocity });
      return true;
    });
    return () => { letGoCards.delete(element); };
  }, [returnToRest, scope]);

  /** Another game has started: a reordered card stands in its place at once, also when React keeps it. */
  const endReorderFlight = useCallback(() => {
    forgetReorderFlights();
    const gesture = gestureRef.current;
    if (!gesture?.reordered) return;
    stopReturn(gesture);
    optionsRef.current.carry?.release();
    if (scope.current) animate(scope.current, { x: 0, y: optionsRef.current.restY() }, { duration: 0 });
    finish(gesture);
  }, [animate, finish, scope]);

  /**
   * The refusal: shake the card where it was let go, then glide it home. A
   * refusal is not a play, so it stops holding auto-pass at once.
   */
  const refuseToRest = useCallback((gesture: CardGesture) => {
    if (gestureRef.current !== gesture) {
      endHold(gesture.owner);
      return;
    }
    const element = scope.current;
    if (element === null) {
      returnToRest(gesture);
      return;
    }
    // Transfer preview suppression before lifting the auto-pass hold.
    // An inspection requested after the release (a log link, say) is deliberate:
    // it waits out the return instead of being cleared with the hover.
    // With a finger on another card at the lift, that card's request is older
    // than the release and still has to survive.
    useUiStore.getState().suppressCardReturnPreview(gesture.owner, {
      restoreRequestsSince: gesture.heldElsewhere ? 0 : gesture.releaseMark,
    });
    endHold(gesture.owner);
    setRefusing(true);
    optionsRef.current.carry?.holdForReturn();
    const still = motionOff();
    setFadingRefusal(!still);
    // The edge stays whole through the shake and fades over the glide home.
    if (!still) roseShadow.jump(UNPLAYABLE_ROSE_SHADOW);
    const shake = playUnplayableShake(element, still);
    const pendingShake = {
      stop: () => {
        cancelShakeSettlement();
        shake.stop();
      },
    };
    gesture.returnAnimation = pendingShake;
    const cancelShakeSettlement = settleWhenDone(shake.promise, () => {
      if (gestureRef.current !== gesture || gesture.returnAnimation !== pendingShake) return;
      shake.stop();
      optionsRef.current.carry?.release();
      apply({ type: "return" });
      if (still) {
        holdStaticRefusal(gesture, element);
        return;
      }
      fadeUnplayableRose(roseShadow, UNPLAYABLE_GLIDE_MS);
      const glide = animate(element, { x: 0, y: optionsRef.current.restY() }, {
        duration: UNPLAYABLE_GLIDE_MS / 1000,
        ease: UNPLAYABLE_GLIDE_EASE,
      });
      gesture.returnAnimation = glide as unknown as { stop?: () => void };
      const settle = () => {
        if (gestureRef.current !== gesture || gesture.returnAnimation !== glide) return;
        finish(gesture);
      };
      settleWhenDone(glide, settle, UNPLAYABLE_GLIDE_MS + RETURN_SETTLE_FALLBACK_MS);
    }, UNPLAYABLE_SHAKE_MS + RETURN_SETTLE_FALLBACK_MS);
  }, [animate, apply, endHold, finish, holdStaticRefusal, motionOff, returnToRest, roseShadow, scope]);

  /**
   * Cancel from any source the surface cannot see. The card goes home and its
   * auto-pass hold is released here rather than when the pointer lifts.
   */
  const cancelGesture = useCallback((suppressClick = true, pressOnly = false) => {
    const press = pressRef.current;
    const gesture = gestureRef.current;
    // Motion may still owe a released press its end callback. Cancelling
    // a newer press before lift must leave that pending play alone.
    const pendingEnd = pressOnly && press?.down && liveRef.current && gesture?.press !== press;
    const lifted = !pendingEnd && liveRef.current && gesture !== null && isCardGestureActive(stateRef.current.phase);
    if (!lifted && (!press?.down || press.cancelled)) return;
    if (press) press.cancelled = true;
    if (pendingEnd) {
      dragControls.cancel();
      if (suppressClick) clickGuards.current.add(press.pointerId);
      return;
    }
    liveRef.current = false;
    const guard = press?.pointerId ?? gesture?.pointerId ?? true;
    if (suppressClick) clickGuards.current.add(guard);
    else clickGuards.current.delete(guard);
    dragControls.cancel();
    clearPlaySurface.current();
    if (lifted) {
      optionsRef.current.onCancel?.();
      returnToRest(gesture);
    } else if (press?.pausedReturn) {
      returnToRest(press.pausedReturn);
    }
  }, [dragControls, returnToRest]);

  const cancelForeignPan = useCallback((event: PointerEvent) => {
    // Motion follows every primary pointer. A finger may already be down
    // elsewhere when a mouse starts a drag, so intercept it before Motion.
    const press = pressRef.current;
    if (press?.down && event.isPrimary && press.pointerId !== event.pointerId) cancelGesture(true, true);
  }, [cancelGesture]);

  const onPointerDownCapture = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    if (!optionsRef.current.draggable || optionsRef.current.disabled
      || !event.isPrimary || event.button !== 0) return;
    if (pressRef.current?.down && !pressRef.current.cancelled) return;
    pressedPointers.current.set(event.pointerType, event.pointerId);
    window.addEventListener("pointermove", cancelForeignPan, true);
    const previous = gestureRef.current;
    const pausedReturn = previous?.returnAnimation == null ? null : previous;
    if (pausedReturn) {
      stopReturn(pausedReturn);
      // Caught, it flies past nothing, and its release may never be reported. Let go, it starts again.
      landReorder(pausedReturn.owner);
    }
    pressRef.current = {
      pointerId: event.pointerId, pointerType: event.pointerType, pausedReturn, down: true, cancelled: false,
    };
  }, [cancelForeignPan]);

  const settlePlay = useCallback(async (gesture: CardGesture, forgetRelease?: () => void) => {
    gesture.submitting = true;
    apply({ type: "release" });
    let outcome: DispatchOutcome | null;
    try {
      outcome = await optionsRef.current.commitPlay();
    } catch (error) {
      outcome = { status: "refused", error };
    } finally {
      gesture.submitting = false;
    }
    forgetRelease?.();
    if (!mountedRef.current) return;
    if (outcome?.status === "refused") {
      refuseToRest(gesture);
      return;
    }
    if (outcome?.status !== "applied") {
      // Superseded or waiting on the player's choice: return without refusal feedback.
      returnToRest(gesture);
      return;
    }
    endHold(gesture.owner);
    // Give React the frame that renders the accepted state. A card that left its
    // zone exits from where it was let go; one that is still shown comes home.
    requestAnimationFrame(() => {
      if (mountedRef.current && presentRef.current) returnToRest(gesture);
      else finish(gesture);
    });
  }, [apply, endHold, finish, refuseToRest, returnToRest]);

  const onDragStart = useCallback(
    (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => {
      if (!optionsRef.current.draggable || pressRef.current?.cancelled) return;
      // A newer pointer owns this card from now on. A return the previous
      // gesture still runs would pull the pose out from under this drag.
      const previous = gestureRef.current;
      const supersededLift = liveRef.current;
      const gesture: CardGesture = {
        owner: newCardGestureHoldOwner(),
        press: pressRef.current,
        pointerId: pointerIdOf(event),
        submitting: false,
        returnAnimation: null,
        staticRefusal: false,
        releaseMark: 0,
        heldElsewhere: false,
      };
      if (optionsRef.current.objectId !== undefined) clearReleaseOrigin(optionsRef.current.objectId);
      gestureRef.current = gesture;
      liveRef.current = true;
      // A hover lift that started after the press would go on writing the y the drag writes.
      if (scope.current) visualElementStore.get(scope.current)?.getValue("y")?.stop();
      movedRef.current = movedPastPanStart(info.offset);
      if (movedRef.current) clickGuards.current.add(gesture.pointerId ?? true);
      roseShadow.stop();
      setRefusing(false);
      // Claim the new hold before dropping the stopped return's, so auto-pass
      // never sees the board unheld between the two. A previous submission that
      // is still settling keeps its own hold until its outcome arrives.
      acquireHold(gesture.owner);
      if (previous !== null && !previous.submitting) {
        stopReturn(previous);
        endHold(previous.owner);
        endReturn(previous.owner);
      }
      if (supersededLift) {
        // The old press ended, but Motion still owes us its deferred drag end.
        // A cancelled drag has already cleared `liveRef` and is not counted.
        staleEndsRef.current += 1;
        clearPlaySurface.current();
        apply({ type: "cancel" });
        optionsRef.current.onCancel?.();
      }
      apply({ type: "lift" });
      optionsRef.current.carry?.begin(scope.current);
      optionsRef.current.onLift?.();
      // Read after onLift has ended the dragged card's own hold.
      gesture.heldElsewhere = useUiStore.getState().touchHoldObjectId != null;
    },
    [acquireHold, apply, endHold, roseShadow, scope],
  );

  const onDrag = useCallback(
    (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => {
      const gesture = gestureRef.current;
      if (!liveRef.current || gesture === null) return;
      if (isGestureCancelEvent(event)) {
        cancelGesture(false);
        return;
      }
      if (movedPastPanStart(info.offset)) {
        movedRef.current = true;
        clickGuards.current.add(gesture.pointerId ?? true);
      }
      apply({ type: "sample", armed: isCardArmed(optionsRef.current.source, info.offset) });
      clearPlaySurface.current();
      clearPlaySurface.current = markPlaySurface(
        scope.current,
        info.point,
        optionsRef.current.playable === true && stateRef.current.armed,
      );
      optionsRef.current.carry?.sample(info.offset, {
        x: info.point.x - window.scrollX,
        y: info.point.y - window.scrollY,
      });
      optionsRef.current.onSample?.(info);
    },
    [apply, cancelGesture, scope],
  );

  const onDragEnd = useCallback(
    (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => {
      if (staleEndsRef.current > 0) {
        staleEndsRef.current -= 1;
        return;
      }
      const gesture = gestureRef.current;
      if (!liveRef.current || gesture === null) return;
      if (isGestureCancelEvent(event)) {
        cancelGesture(false);
        return;
      }
      clearPlaySurface.current();
      liveRef.current = false;
      // Use the release offset as well as samples; pointerup can come between
      // Motion frames. Do not re-arm a click already handled in capture.
      const moved = movedRef.current || movedPastPanStart(info.offset);
      optionsRef.current.onRelease?.();
      // A long press on another card can also fire after the lift.
      gesture.heldElsewhere ||= useUiStore.getState().touchHoldObjectId != null;
      // The pointer crossed cards while dragging; a drag leaves nothing to
      // inspect. (A click keeps whatever it is inspecting.) With a finger on
      // another card at the lift, what shows is that player's, whenever they lift it.
      if (moved && !gesture.heldElsewhere) useUiStore.getState().inspectObject(null);
      gesture.releaseMark = useUiStore.getState().previewRequestMark();

      if (!moved) {
        clickGuards.current.delete(gesture.pointerId ?? true);
        returnToRest(gesture);
        return;
      }

      const point = "clientX" in event ? { x: event.clientX, y: event.clientY } : info.point;
      const release = optionsRef.current.decide({ offset: info.offset, point });
      switch (release.kind) {
        case "reorder": {
          let reordered = false;
          // The commit moves the card to its new slot and leaves it where it is painted.
          const velocity = speedHome(scope.current, () => { reordered = optionsRef.current.commitReorder?.(point) ?? false; });
          // Back in its own slot it goes home like any other card.
          returnToRest(gesture, reordered ? { velocity } : undefined);
          break;
        }
        case "return":
          returnToRest(gesture);
          break;
        case "refuse":
          refuseToRest(gesture);
          break;
        case "play": {
          // Measure before carry returns its composited pose to the fan.
          const id = optionsRef.current.objectId;
          const forgetRelease = id !== undefined && !motionOff() ? rememberReleaseFromElement(id, scope.current) : undefined;
          optionsRef.current.carry?.release();
          void settlePlay(gesture, forgetRelease);
          break;
        }
      }
    },
    [cancelGesture, motionOff, refuseToRest, returnToRest, scope, settlePlay],
  );

  const onClickCapture = useCallback((event: ReactMouseEvent<HTMLElement>) => {
    if (event.detail === 0) return; // Keyboard/assistive activation is not a pointer press.
    if (event.detail === 1) blockedClickInSequenceRef.current = false;
    const guard = guardedPointer(clickGuards.current, lastRelease.current, event);
    if (guard === undefined) return;
    clickGuards.current.delete(guard);
    // One release identifies one compatibility click. A delayed click
    // from a second device still has its own guard after this one.
    lastRelease.current = null;
    blockedClickInSequenceRef.current = true;
    event.preventDefault();
    event.stopPropagation();
  }, []);

  const onDoubleClickCapture = useCallback((event: ReactMouseEvent<HTMLElement>) => {
    if (guardedPointer(clickGuards.current, lastRelease.current, event) === undefined && !blockedClickInSequenceRef.current) return;
    blockedClickInSequenceRef.current = false;
    event.preventDefault();
    event.stopPropagation();
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    const heldOwners = heldOwnersRef.current;
    return () => {
      mountedRef.current = false;
      roseShadow.stop();
      clearPlaySurface.current();
      const lifted = liveRef.current;
      const pressed = pressRef.current?.down;
      const gesture = gestureRef.current;
      liveRef.current = false;
      staleEndsRef.current = 0;
      pressRef.current = null;
      gestureRef.current = null;
      if (lifted || pressed) dragControls.cancel();
      if (lifted) optionsRef.current.onCancel?.();
      if (gesture) {
        stopReturn(gesture);
        endReturn(gesture.owner);
      }
      // Only the owners this hook claimed: every fan card mounts its own hook.
      for (const owner of heldOwners) {
        useUiStore.getState().releaseCardGestureHold(owner);
      }
      heldOwners.clear();
    };
  }, [dragControls, roseShadow]);

  // Motion tracks only the primary pan. Track contacts from the initial press,
  // including the interval before its pan threshold.
  useEffect(() => {
    const onPointerDown = (event: PointerEvent) => {
      const press = pressRef.current;
      const primary = event.isPrimary && event.button === 0;
      if (primary) clickGuards.current.delete(event.pointerId);
      if (press?.down) {
        if (!primary || event.pointerType !== press.pointerType) {
          if (press.pointerId !== event.pointerId) cancelGesture(true, true);
          return;
        }
        // There can be only one primary press of this pointer type. A new one
        // means we missed the old up/cancel (for example while hidden).
        window.removeEventListener("pointermove", cancelForeignPan, true);
        if (!press.cancelled) cancelGesture(false, true);
        press.down = false;
      }
      const gesture = gestureRef.current;
      if (press === null && liveRef.current && gesture?.pointerId != null && gesture.pointerId !== event.pointerId) {
        cancelGesture();
        return;
      }
      if (primary) {
        pressedPointers.current.delete(event.pointerType);
        for (const id of clickGuards.current) {
          if (id === true || !Array.from(pressedPointers.current.values()).includes(id)) {
            clickGuards.current.delete(id);
          }
        }
        lastRelease.current = null;
      }
    };
    const onPointerEnd = (event: PointerEvent) => {
      // Only a press begun on this card can identify its compatibility
      // click. A release elsewhere must not overwrite a cancelled touch.
      for (const [type, id] of pressedPointers.current) {
        if (id !== event.pointerId) continue;
        pressedPointers.current.delete(type);
        if (isGestureCancelEvent(event)) clickGuards.current.delete(id);
        else lastRelease.current = id;
        break;
      }
      cancelForeignPan(event);
      const press = pressRef.current;
      if (!press?.down || press.pointerId !== event.pointerId) return;
      window.removeEventListener("pointermove", cancelForeignPan, true);
      if (isGestureCancelEvent(event)) cancelGesture(false, true);
      press.down = false;
      if (!press.cancelled && !liveRef.current && press.pausedReturn) {
        // A plain press has no Motion drag-end callback to resume the return.
        returnToRest(press.pausedReturn);
      }
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("pointerup", onPointerEnd, true);
    window.addEventListener("pointercancel", onPointerEnd, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("pointermove", cancelForeignPan, true);
      window.removeEventListener("pointerup", onPointerEnd, true);
      window.removeEventListener("pointercancel", onPointerEnd, true);
    };
  }, [cancelForeignPan, cancelGesture, returnToRest]);

  // The reducer refuses `cancel` once a release has submitted, so a submission's
  // own prompt change never steals its outcome.
  useEffect(() => {
    const unsubscribe = useGameStore.subscribe((next, prev) => {
      const newSession = next.gameSessionGeneration !== prev.gameSessionGeneration;
      if (
        (next.pendingUndoId !== prev.pendingUndoId && next.pendingUndoId !== null)
        || newSession
        || next.waitingFor !== prev.waitingFor
      ) {
        cancelGesture();
      }
      if (newSession) endReorderFlight();
    });
    const onVisibility = () => {
      if (document.hidden) cancelGesture();
    };
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      unsubscribe();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [cancelGesture, endReorderFlight]);

  useEffect(() => {
    if (options.disabled || !isPresent) cancelGesture();
  }, [options.disabled, isPresent, cancelGesture]);

  return {
    scope,
    surface: {
      drag: options.draggable,
      dragControls,
      dragConstraints: false,
      dragElastic: 0,
      dragMomentum: false,
      dragSnapToOrigin: false,
      onPointerDownCapture,
      onClickCapture,
      onDoubleClickCapture,
      onDragStart,
      onDrag,
      onDragEnd,
    },
    phase: state.phase,
    armed: state.armed,
    refusing,
    roseShadow: refusing && fadingRefusal ? roseShadow : "",
  };
}
