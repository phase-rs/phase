import { useCallback, useEffect, useLayoutEffect, useRef } from "react";
import type { PointerEvent as ReactPointerEvent, RefObject } from "react";
import { useReducedMotion } from "framer-motion";

import { carryFaceRect } from "../../animation/cardCarry.ts";
import { UNPLAYABLE_GLIDE_MS } from "../../animation/unplayableCard.ts";
import type { DispatchOutcome } from "../../game/dispatch.ts";
import { HAND_PLAY_THRESHOLD_PX } from "../../game/cardGesture/release.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { hoverOwner, newCardGestureHoldOwner, useUiStore, type MobileHandGesture } from "../../stores/uiStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";

const HOLD_DELAY_MS = 400;
const PRE_HOLD_MOVE_THRESHOLD_PX = 12;
// A held finger naturally drifts a few CSS pixels. Require a deliberate lift
// before replacing the large inspection preview with the movable hand card.
const HELD_CARD_DRAG_START_PX = 16;
const VERTICAL_SCRUB_TOLERANCE_PX = 28;
const RELEASE_CLICK_SUPPRESSION_MS = 750;

function cardAtPoint(container: HTMLElement, x: number, y: number) {
  let closest: { card: HTMLElement; rect: DOMRect } | null = null;
  let bestDistance = Infinity;
  for (const card of container.querySelectorAll<HTMLElement>("[data-hand-card][data-object-id]")) {
    // A watched player's hidden card has nothing to look at, and a leaving card
    // lies over the ones that take its place.
    if (card.style.visibility === "hidden" || card.dataset.cardBack !== undefined || card.closest("[inert]")) continue;
    const rect = carryFaceRect(card);
    if (x < rect.left || x > rect.right
      || y < rect.top - VERTICAL_SCRUB_TOLERANCE_PX
      || y > rect.bottom + VERTICAL_SCRUB_TOLERANCE_PX) continue;
    const distance = Math.abs(x - (rect.left + rect.right) / 2);
    if (distance >= bestDistance) continue;
    closest = { card, rect };
    bestDistance = distance;
  }
  return closest;
}

/**
 * Mobile hand interaction matching Arena's gesture split:
 *
 * - a short tap remains available to open the full hand drawer;
 * - holding activates a non-blocking preview;
 * - horizontal movement while held scrubs across adjacent fanned cards;
 * - dragging a directly castable card above the hand arms release-to-cast;
 * - release elsewhere dismisses the preview without casting.
 *
 * The fan cards carry no gesture of their own on mobile; their events bubble to
 * this hook's one pointer-captured surface, so the target never moves with them.
 */
export function useHandScrubPreview(
  containerRef: RefObject<HTMLElement | null>,
  enabled: boolean,
  options: {
    onPreviewRelease?: (objectId: number) => void;
    isPlayable?: (objectId: number) => boolean;
    canReleaseToCast?: (objectId: number) => boolean;
    /** Returns the submission's settlement when one is sent: the held pose and
     *  the auto-pass hold stay live until it resolves. */
    onReleaseToCast?: (objectId: number) => Promise<DispatchOutcome | null | void> | void;
  } = {},
) {
  const { isPlayable, canReleaseToCast, onReleaseToCast, onPreviewRelease } = options;
  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);
  const scrubMark = useRef(0);
  const setMobileHandGesture = useUiStore((s) => s.setMobileHandGesture);
  const beginTouchHold = useUiStore((s) => s.beginTouchHold);
  const shouldReduceMotion = useReducedMotion();
  const reducedMotionRef = useRef(shouldReduceMotion);
  reducedMotionRef.current = shouldReduceMotion;
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pointerIdRef = useRef<number | null>(null);
  const startRef = useRef({ x: 0, y: 0 });
  const scrubbingRef = useRef(false);
  const activeCardRef = useRef<HTMLElement | null>(null);
  const activeObjectIdRef = useRef<number | null>(null);
  const cardGrabOffsetXRef = useRef(0);
  const cardGrabOffsetYRef = useRef(0);
  const sourceOriginRef = useRef({
    bottom: 0,
    centerX: 0,
    height: 0,
    rotation: 0,
    top: 0,
    width: 0,
  });
  const draggingCardRef = useRef(false);
  const suppressClickRef = useRef(false);
  const suppressResetRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** Only the current gesture may update or clear the held pose after release. */
  const gestureGenerationRef = useRef(0);
  /** The owner id of the gesture currently on the hand, if any. */
  const holdOwnerRef = useRef<string | null>(null);
  const refusalRef = useRef<{
    owner: string;
    gesture: MobileHandGesture;
    staticTimer?: ReturnType<typeof setTimeout>;
  } | null>(null);
  /** Read by a deferred settlement: a disabled hand must not start a glide. */
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  /** Every owner id this hook acquired and has not released yet. */
  const heldOwnersRef = useRef<Set<string>>(new Set());

  const acquireHold = useCallback((owner: string) => {
    heldOwnersRef.current.add(owner);
    useUiStore.getState().acquireCardGestureHold(owner);
  }, []);

  const releaseHold = useCallback((owner: string | null) => {
    if (owner === null || !heldOwnersRef.current.delete(owner)) return;
    useUiStore.getState().releaseCardGestureHold(owner);
  }, []);

  const releaseAllHolds = useCallback(() => {
    for (const owner of heldOwnersRef.current) releaseHold(owner);
  }, [releaseHold]);

  /** Retire only this return's pose and preview suppression. */
  const endGlide = useCallback(() => {
    const refusal = refusalRef.current;
    if (refusal === null) return;
    refusalRef.current = null;
    clearTimeout(refusal.staticTimer);
    const state = useUiStore.getState();
    if (state.mobileHandGesture === refusal.gesture) state.setMobileHandGesture(null);
    state.releaseCardReturnPreview(refusal.owner);
  }, []);

  const clearClickSuppression = useCallback(() => {
    suppressClickRef.current = false;
    if (suppressResetRef.current != null) {
      clearTimeout(suppressResetRef.current);
      suppressResetRef.current = null;
    }
  }, []);

  const clearHoldTimer = useCallback(() => {
    if (timerRef.current != null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const clearActiveCard = useCallback(() => {
    activeCardRef.current?.removeAttribute("data-hand-touch-active");
    activeCardRef.current = null;
    activeObjectIdRef.current = null;
    draggingCardRef.current = false;
  }, []);

  const inspectAtPoint = useCallback(
    (x: number, y: number, pointerType: string) => {
      const container = containerRef.current;
      if (!container) return null;
      const hit = cardAtPoint(container, x, y);
      if (!hit) return activeObjectIdRef.current;
      const { card, rect } = hit;
      if (card === activeCardRef.current) return activeObjectIdRef.current;

      const objectId = Number(card.dataset.objectId);
      if (!Number.isFinite(objectId)) return activeObjectIdRef.current;

      clearActiveCard();
      card.dataset.handTouchActive = "true";
      activeCardRef.current = card;
      activeObjectIdRef.current = objectId;
      const centerX = (rect.left + rect.right) / 2;
      const rotation = Number(card.dataset.handRotation);
      const height = card.offsetHeight || rect.height;
      sourceOriginRef.current = {
        bottom: rect.bottom,
        centerX,
        height,
        rotation: Number.isFinite(rotation) ? rotation : 0,
        top: rect.bottom - height,
        width: card.offsetWidth || rect.width,
      };
      cardGrabOffsetXRef.current = x - centerX;
      cardGrabOffsetYRef.current = y - (rect.bottom - height / 2);
      // Publish the hold before the inspection, so the preview's first render
      // already knows it is the centred touch hold; the flag also survives
      // scrubbing onto the next card.
      beginTouchHold(objectId);
      // A refusal on another surface holds previews back: the held card is still acquired (a
      // release plays it), and its preview is a request that is shown once the refusal ends.
      const refusalActive = useUiStore.getState().cardReturnPreviewOwners.size > 0;
      inspectObjectSticky(objectId, undefined, "cursor", undefined, "playerHand", refusalActive ? hoverOwner(objectId) : undefined, pointerType);
      scrubMark.current = useUiStore.getState().previewRequestMark();
      return objectId;
    },
    [beginTouchHold, clearActiveCard, containerRef, inspectObjectSticky],
  );

  const updateGesture = useCallback(
    (objectId: number, x: number, y: number, phase: "preview" | "drag") => {
      const container = containerRef.current;
      if (!activeCardRef.current || !container) return;
      const bounds = container.getBoundingClientRect();
      const playable = isPlayable?.(objectId) ?? false;
      const offsetY = Math.min(0, y - startRef.current.y);
      const abovePlayLine = phase === "drag"
        && offsetY < HAND_PLAY_THRESHOLD_PX
        && y < bounds.top;
      const castReady = abovePlayLine && playable && (canReleaseToCast?.(objectId) ?? false);
      setMobileHandGesture({
        objectId,
        phase,
        sourceOrigin: sourceOriginRef.current,
        offsetX: x - sourceOriginRef.current.centerX - cardGrabOffsetXRef.current,
        offsetY,
        grabX: cardGrabOffsetXRef.current,
        grabY: cardGrabOffsetYRef.current,
        playable,
        castReady,
      });
      return abovePlayLine;
    },
    [canReleaseToCast, containerRef, isPlayable, setMobileHandGesture],
  );

  const retireScrubPreview = useCallback(() => {
    const state = useUiStore.getState();
    // A mouse can replace the inspection without taking touch ownership.
    // A pen takes both. endTouchHold only releases the scrubbed card and
    // preserves a newer deliberate inspection, including the mouse's.
    if (state.deliberateInspection && state.deliberateInspection.mark > scrubMark.current) {
      if (state.mobileHandGesture) state.endTouchHold(state.mobileHandGesture.objectId);
      state.setMobileHandGesture(null);
    } else {
      state.dismissPreview();
    }
  }, []);

  const finishScrub = useCallback((
    mode: "release" | "cancel" | "interrupt",
    releasedAbovePlayLine = false,
  ) => {
    const wasScrubbing = scrubbingRef.current;
    const generation = ++gestureGenerationRef.current;
    const owner = holdOwnerRef.current;
    // Read before the preview is dismissed: dismissal also drops the gesture.
    const heldGesture = useUiStore.getState().mobileHandGesture;
    const castGesture = releasedAbovePlayLine && heldGesture?.castReady ? heldGesture : null;
    clearHoldTimer();
    scrubbingRef.current = false;
    const pointerId = pointerIdRef.current;
    pointerIdRef.current = null;
    holdOwnerRef.current = null;
    // Clear ownership first: our explicit release can itself emit lostpointercapture.
    if (pointerId !== null) {
      const container = containerRef.current;
      if (container?.hasPointerCapture?.(pointerId)) container.releasePointerCapture(pointerId);
    }
    clearActiveCard();
    if (wasScrubbing) {
      retireScrubPreview();
      if (mode === "release" && heldGesture?.phase === "preview") onPreviewRelease?.(heldGesture.objectId);
      if (mode !== "interrupt") {
        suppressClickRef.current = true;
        clearTimeout(suppressResetRef.current ?? undefined);
        // WKWebView can dispatch the compatibility click well after pointerup.
        // Keep the guard alive long enough to consume it; a new pointer gesture
        // clears the guard immediately so a deliberate follow-up tap still works.
        suppressResetRef.current = setTimeout(
          clearClickSuppression,
          RELEASE_CLICK_SUPPRESSION_MS,
        );
      }
    }
    // Requests made after this point (a tap, click or long press) outlast a refusal.
    const releaseMark = scrubMark.current;
    const returnHeldCard = (refused: boolean) => {
      if (mode === "interrupt" || heldGesture?.phase !== "drag" || !enabledRef.current) return;
      const returningGesture: MobileHandGesture = {
        ...heldGesture,
        phase: "return",
        playable: false,
        castReady: false,
        refused,
      };
      if (refused && owner !== null) {
        const settle = () => {
          if (refusalRef.current?.gesture === returningGesture) endGlide();
        };
        const motionEnabled = !reducedMotionRef.current
          && usePreferencesStore.getState().animationSpeedMultiplier > 0;
        // An animated return starts its clock when the portal renders it. Only
        // the static cue uses a hold measured from the release.
        if (motionEnabled) returningGesture.completeReturn = settle;
        refusalRef.current = {
          owner,
          gesture: returningGesture,
          staticTimer: motionEnabled ? undefined : setTimeout(settle, UNPLAYABLE_GLIDE_MS),
        };
        // Keep newer deliberate requests, but don't resurrect the hover from the lift.
        useUiStore.getState().suppressCardReturnPreview(owner, { restoreRequestsSince: releaseMark });
      }
      setMobileHandGesture(returningGesture);
    };
    if (castGesture === null) {
      returnHeldCard(releasedAbovePlayLine);
      releaseHold(owner);
      return;
    }
    // The submission owns the held pose and the auto-pass hold until it
    // settles: a card whose dispatch is still in flight is still held, and a
    // gesture that starts meanwhile claims a newer owner that this settlement
    // must not release.
    const { adapter, gameId, gameSessionGeneration, rewindCount, pendingUndoId } = useGameStore.getState();
    const ownsPose = () => {
      const current = useGameStore.getState();
      return enabledRef.current && gestureGenerationRef.current === generation
        && current.adapter === adapter && current.gameId === gameId
        && current.gameSessionGeneration === gameSessionGeneration
        && current.rewindCount === rewindCount && current.pendingUndoId === pendingUndoId;
    };
    const pending = onReleaseToCast?.(castGesture.objectId);
    if (!(pending instanceof Promise)) {
      releaseHold(owner);
      return;
    }
    const submitted: MobileHandGesture = { ...castGesture, phase: "submitted" };
    if (ownsPose()) setMobileHandGesture(submitted);
    const settle = (outcome: DispatchOutcome | null | void) => {
      if (ownsPose() && useUiStore.getState().mobileHandGesture === submitted) {
        if (outcome === null) returnHeldCard(false);
        else if (outcome && outcome.status !== "applied") returnHeldCard(outcome.status === "refused");
        else setMobileHandGesture(null);
      }
      releaseHold(owner);
    };
    void pending.then(settle, (error: unknown) => settle({ status: "refused", error }));
  }, [
    clearActiveCard, clearClickSuppression, clearHoldTimer, containerRef, retireScrubPreview,
    endGlide, onReleaseToCast, onPreviewRelease, releaseHold, setMobileHandGesture,
  ]);

  // An outside dismissal can remove the visual without going through this
  // hook. Its owner must not keep suppressing inspections after that.
  useLayoutEffect(() => useUiStore.subscribe((next, previous) => {
    if (refusalRef.current?.gesture === previous.mobileHandGesture
      && next.mobileHandGesture !== previous.mobileHandGesture) endGlide();
  }), [endGlide]);

  // Pointer-only interruption: a submitted cast may change its own prompt.
  const cancelScrub = useCallback(() => {
    if (pointerIdRef.current !== null) finishScrub("interrupt");
  }, [finishScrub]);

  const invalidateScrub = useCallback(() => {
    gestureGenerationRef.current += 1;
    cancelScrub();
    endGlide();
    releaseAllHolds();
    clearClickSuppression();
    if (useUiStore.getState().mobileHandGesture !== null) setMobileHandGesture(null);
  }, [cancelScrub, clearClickSuppression, endGlide, releaseAllHolds, setMobileHandGesture]);

  useLayoutEffect(() => {
    return () => {
      gestureGenerationRef.current += 1;
      clearHoldTimer();
      clearActiveCard();
      clearClickSuppression();
      releaseAllHolds();
      endGlide();
      if (scrubbingRef.current) retireScrubPreview();
      else setMobileHandGesture(null);
      pointerIdRef.current = null;
      holdOwnerRef.current = null;
      scrubbingRef.current = false;
    };
  }, [
    clearActiveCard, clearClickSuppression, clearHoldTimer, retireScrubPreview, endGlide,
    releaseAllHolds, setMobileHandGesture,
  ]);

  // A second finger that lands anywhere else never reaches the hand's React
  // pointer stream. Observe contacts at the window while a gesture is live so
  // a touch on the battlefield still takes the hand's gesture away.
  useEffect(() => {
    if (!enabled || typeof window === "undefined") return;
    const onWindowPointerDown = (event: PointerEvent) => {
      if (pointerIdRef.current === null) return;
      if (event.pointerId === pointerIdRef.current) return;
      // A wing or companion card has its own drag: a mouse or pen working one is
      // not a second finger, and leaves the held card shown.
      if (event.pointerType !== "touch" && event.target instanceof Element
        && event.target.closest("[data-zone-fan-card], [data-companion-fan-card], [data-companion-hold-patch]")) return;
      finishScrub("cancel");
    };
    // Capture is best-effort. An up/cancel routed outside the hand must
    // still clean up, but is not a release-to-cast from the hand.
    const onWindowPointerEnd = (event: PointerEvent) => {
      if (event.pointerId !== pointerIdRef.current) return;
      if (!(event.target instanceof Node) || !containerRef.current?.contains(event.target)) cancelScrub();
    };
    window.addEventListener("pointerdown", onWindowPointerDown, true);
    window.addEventListener("pointerup", onWindowPointerEnd, true);
    window.addEventListener("pointercancel", onWindowPointerEnd, true);
    return () => {
      window.removeEventListener("pointerdown", onWindowPointerDown, true);
      window.removeEventListener("pointerup", onWindowPointerEnd, true);
      window.removeEventListener("pointercancel", onWindowPointerEnd, true);
    };
  }, [enabled, cancelScrub, containerRef, finishScrub]);

  useLayoutEffect(() => {
    if (enabled) return;
    // Retire the pose even if another surface already dismissed it. An in-flight
    // submission keeps its auto-pass hold, but can't bring its pose back.
    gestureGenerationRef.current += 1;
    cancelScrub();
    endGlide();
    clearClickSuppression();
    if (useUiStore.getState().mobileHandGesture !== null) setMobileHandGesture(null);
  }, [cancelScrub, clearClickSuppression, enabled, endGlide, setMobileHandGesture]);

  // Game ownership changes retire the gesture's visuals and holds, even after
  // pointer-up. An already submitted action still belongs to dispatch.
  useLayoutEffect(() => {
    const unsubscribe = useGameStore.subscribe((next, prev) => {
      if (!enabledRef.current && heldOwnersRef.current.size === 0) return;
      if (
        (next.pendingUndoId !== prev.pendingUndoId && next.pendingUndoId !== null)
        || next.gameSessionGeneration !== prev.gameSessionGeneration
        || next.rewindCount !== prev.rewindCount
        || next.gameId !== prev.gameId
        || next.adapter !== prev.adapter
      ) {
        invalidateScrub();
      } else if (next.waitingFor !== prev.waitingFor) {
        cancelScrub();
      }
    });
    const onVisibility = () => {
      if (typeof document !== "undefined" && document.hidden) cancelScrub();
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibility);
    }
    return () => {
      unsubscribe();
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility);
      }
    };
  }, [cancelScrub, invalidateScrub]);

  // The card under the hold can leave the DOM while the finger is still down
  // (a cast, a hide-filter, a breakpoint change). Its owner is gone, so end the
  // hold here rather than leaving the centred view and the store flag up until
  // the lift.
  useEffect(() => {
    if (!enabled) return;
    const container = containerRef.current;
    if (!container) return;
    const observer = new MutationObserver(() => {
      const card = activeCardRef.current;
      if (card != null && !card.isConnected) finishScrub("cancel");
    });
    observer.observe(container, { childList: true, subtree: true });
    return () => observer.disconnect();
  }, [containerRef, enabled, finishScrub]);

  useEffect(() => {
    const container = containerRef.current;
    if (!enabled || !container) return;

    // `touch-action: none` is the declarative guard, but iOS Safari/WKWebView
    // can still begin rubber-banding while the long-press timer is pending.
    // Claim touch movement that started on the hand with a non-passive native
    // listener so the browser cannot move the viewport before scrubbing starts.
    const preventNativeHandPan = (event: TouchEvent) => {
      if (pointerIdRef.current == null || !event.cancelable) return;
      event.preventDefault();
    };

    container.addEventListener("touchmove", preventNativeHandPan, { passive: false });
    return () => container.removeEventListener("touchmove", preventNativeHandPan);
  }, [containerRef, enabled]);

  const onPointerDown = useCallback(
    (event: ReactPointerEvent<HTMLElement>) => {
      if (!enabled) return;
      if (pointerIdRef.current !== null) return;
      if (event.pointerType === "mouse" || !event.isPrimary || event.button !== 0) {
        return;
      }

      // Wings and the companion own their own Motion presses. Capturing them
      // here would retarget the release/click to the drawer-opening container.
      if (
        event.target instanceof Element
        && event.target.closest("[data-zone-fan-card], [data-companion-fan-card]")
      ) {
        return;
      }

      clearClickSuppression();
      clearHoldTimer();
      setMobileHandGesture(null);
      // A new gesture owns a new generation: an older in-flight submission
      // settling later must not clear this gesture's pose or hold.
      gestureGenerationRef.current += 1;
      endGlide();
      const owner = newCardGestureHoldOwner();
      holdOwnerRef.current = owner;
      pointerIdRef.current = event.pointerId;
      startRef.current = { x: event.clientX, y: event.clientY };
      try {
        event.currentTarget.setPointerCapture(event.pointerId);
      } catch {
        // Pointer capture is best-effort on older WKWebView versions.
      }

      const { x, y } = startRef.current;
      const { pointerType } = event;
      const fireHold = () => {
        timerRef.current = null;
        // The card is acquired at the normal hold boundary even while a refusal holds previews
        // back; only the preview's visibility waits (see inspectAtPoint).
        const objectId = inspectAtPoint(x, y, pointerType);
        scrubbingRef.current = objectId != null;
        if (objectId != null) {
          acquireHold(owner);
          updateGesture(objectId, x, y, "preview");
        }
      };
      timerRef.current = setTimeout(fireHold, HOLD_DELAY_MS);
    },
    [acquireHold, clearClickSuppression, clearHoldTimer, enabled, endGlide, inspectAtPoint, setMobileHandGesture, updateGesture],
  );

  const onPointerMove = useCallback(
    (event: ReactPointerEvent<HTMLElement>) => {
      if (pointerIdRef.current !== event.pointerId) return;

      // Claim the gesture throughout the hold delay as well as during active
      // scrubbing. Waiting until the preview opens lets WebKit start a native
      // pan that pointer capture cannot take back.
      event.preventDefault();

      if (!scrubbingRef.current) {
        const dx = event.clientX - startRef.current.x;
        const dy = event.clientY - startRef.current.y;
        if (
          dx * dx + dy * dy
          > PRE_HOLD_MOVE_THRESHOLD_PX * PRE_HOLD_MOVE_THRESHOLD_PX
        ) {
          clearHoldTimer();
        }
        return;
      }

      const offsetY = event.clientY - startRef.current.y;
      if (offsetY <= -HELD_CARD_DRAG_START_PX) draggingCardRef.current = true;
      const objectId = draggingCardRef.current
        ? activeObjectIdRef.current
        : inspectAtPoint(event.clientX, event.clientY, event.pointerType);
      if (objectId != null) {
        updateGesture(
          objectId,
          event.clientX,
          event.clientY,
          draggingCardRef.current ? "drag" : "preview",
        );
      }
    },
    [clearHoldTimer, inspectAtPoint, updateGesture],
  );

  const onPointerUp = useCallback(
    (event: ReactPointerEvent<HTMLElement>) => {
      if (pointerIdRef.current !== event.pointerId) return;
      if (scrubbingRef.current) event.preventDefault();
      // WebKit may deliver the finger's final position only with pointerup.
      // Recompute from that authoritative coordinate so returning below the
      // cast boundary always disarms release-to-cast, even when no final
      // pointermove was emitted.
      const objectId = activeObjectIdRef.current;
      const releasedAbovePlayLine = scrubbingRef.current && draggingCardRef.current
        && objectId != null && updateGesture(objectId, event.clientX, event.clientY, "drag") === true;
      finishScrub("release", releasedAbovePlayLine);
    },
    [finishScrub, updateGesture],
  );

  const onPointerCancel = useCallback(
    (event: ReactPointerEvent<HTMLElement>) => {
      if (pointerIdRef.current !== event.pointerId) return;
      finishScrub("cancel");
    },
    [finishScrub],
  );

  const consumeClick = useCallback(() => {
    if (!suppressClickRef.current) return false;
    clearClickSuppression();
    return true;
  }, [clearClickSuppression]);

  return {
    handlers: { onPointerDown, onPointerMove, onPointerUp, onPointerCancel, onLostPointerCapture: onPointerCancel },
    consumeClick,
    invalidateScrub,
  };
}
