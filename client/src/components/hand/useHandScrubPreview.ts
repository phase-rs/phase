import { useCallback, useEffect, useRef } from "react";
import type { PointerEvent as ReactPointerEvent, RefObject } from "react";

import { UNPLAYABLE_GLIDE_MS } from "../../animation/unplayableCard.ts";
import type { DispatchOutcome } from "../../game/dispatch.ts";
import { HAND_PLAY_THRESHOLD_PX } from "../../game/cardGesture/release.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { hoverOwner, newCardGestureHoldOwner, useUiStore } from "../../stores/uiStore.ts";

const HOLD_DELAY_MS = 400;
const PRE_HOLD_MOVE_THRESHOLD_PX = 12;
// A held finger naturally drifts a few CSS pixels. Require a deliberate lift
// before replacing the large inspection preview with the movable hand card.
const HELD_CARD_DRAG_START_PX = 16;
const VERTICAL_SCRUB_TOLERANCE_PX = 28;
const RELEASE_CLICK_SUPPRESSION_MS = 750;

function cardAtPoint(container: HTMLElement, x: number, y: number): HTMLElement | null {
  const candidates = Array.from(
    container.querySelectorAll<HTMLElement>("[data-hand-card][data-object-id]"),
  )
    .map((element) => ({ element, rect: element.getBoundingClientRect() }))
    .filter(({ rect }) =>
      x >= rect.left
      && x <= rect.right
      && y >= rect.top - VERTICAL_SCRUB_TOLERANCE_PX
      && y <= rect.bottom + VERTICAL_SCRUB_TOLERANCE_PX
    );

  if (candidates.length === 0) return null;

  candidates.sort((a, b) => {
    const aDistance = Math.abs(x - (a.rect.left + a.rect.right) / 2);
    const bDistance = Math.abs(x - (b.rect.left + b.rect.right) / 2);
    return aDistance - bDistance;
  });
  return candidates[0].element;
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
    isPlayable?: (objectId: number) => boolean;
    canReleaseToCast?: (objectId: number) => boolean;
    /** Returns the submission's settlement when one is sent: the held pose and
     *  the auto-pass hold stay live until it resolves. */
    onReleaseToCast?: (objectId: number) => Promise<DispatchOutcome | null | void> | void;
  } = {},
) {
  const { isPlayable, canReleaseToCast, onReleaseToCast } = options;
  const inspectObject = useUiStore((s) => s.inspectObject);
  const setPreviewSticky = useUiStore((s) => s.setPreviewSticky);
  const dismissPreview = useUiStore((s) => s.dismissPreview);
  const setMobileHandGesture = useUiStore((s) => s.setMobileHandGesture);
  const beginTouchHold = useUiStore((s) => s.beginTouchHold);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pointerIdRef = useRef<number | null>(null);
  const startRef = useRef({ x: 0, y: 0 });
  const scrubbingRef = useRef(false);
  const activeCardRef = useRef<HTMLElement | null>(null);
  const activeObjectIdRef = useRef<number | null>(null);
  const cardGrabOffsetXRef = useRef(0);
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
  /** The owner of preview suppression during the current refusal glide, if any. */
  const returnPreviewOwnerRef = useRef<string | null>(null);
  /** The timer that ends the refusal glide; at most one is live. */
  const glideTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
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

  const releaseReturnPreview = useCallback((owner: string | null) => {
    if (owner === null) return;
    if (returnPreviewOwnerRef.current === owner) returnPreviewOwnerRef.current = null;
    useUiStore.getState().releaseCardReturnPreview(owner);
  }, []);

  /** End the refusal glide now: the pose, the suppression and its timer go together. */
  const endGlide = useCallback(() => {
    if (glideTimerRef.current != null) {
      clearTimeout(glideTimerRef.current);
      glideTimerRef.current = null;
    }
    const owner = returnPreviewOwnerRef.current;
    if (owner === null) return;
    if (useUiStore.getState().mobileHandGesture?.refused) setMobileHandGesture(null);
    releaseReturnPreview(owner);
  }, [releaseReturnPreview, setMobileHandGesture]);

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
    (x: number, y: number) => {
      const container = containerRef.current;
      if (!container) return null;
      const card = cardAtPoint(container, x, y);
      if (!card) return activeObjectIdRef.current;
      if (card === activeCardRef.current) return activeObjectIdRef.current;

      const objectId = Number(card.dataset.objectId);
      if (!Number.isFinite(objectId)) return activeObjectIdRef.current;

      clearActiveCard();
      card.dataset.handTouchActive = "true";
      activeCardRef.current = card;
      activeObjectIdRef.current = objectId;
      const rect = card.getBoundingClientRect();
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
      // Publish the hold before the inspection, so the preview's first render
      // already knows it is the centred touch hold; the flag also survives
      // scrubbing onto the next card.
      beginTouchHold(objectId);
      // A refusal on another surface holds previews back: the held card is still acquired (a
      // release plays it), and its preview is a request that is shown once the refusal ends.
      if (useUiStore.getState().cardReturnPreviewOwners.size > 0) {
        useUiStore.getState().inspectObjectSticky(objectId, 0, "cursor", undefined, "playerHand", hoverOwner(objectId));
      } else {
        inspectObject(objectId, undefined, "immediate", "cursor", "playerHand");
      }
      setPreviewSticky(true);
      return objectId;
    },
    [beginTouchHold, clearActiveCard, containerRef, inspectObject, setPreviewSticky],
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
        playable,
        castReady,
      });
      return abovePlayLine;
    },
    [canReleaseToCast, containerRef, isPlayable, setMobileHandGesture],
  );

  const finishScrub = useCallback((releasedAbovePlayLine: boolean, suppressClick = true) => {
    const wasScrubbing = scrubbingRef.current;
    const generation = ++gestureGenerationRef.current;
    const owner = holdOwnerRef.current;
    // Read before the preview is dismissed: dismissal also drops the gesture.
    const heldGesture = useUiStore.getState().mobileHandGesture;
    const castObjectId = releasedAbovePlayLine && heldGesture?.castReady
      ? heldGesture.objectId
      : null;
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
      dismissPreview();
      if (suppressClick) {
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
    const releaseMark = useUiStore.getState().previewRequestMark();
    const settle = (refused: boolean) => {
      releaseHold(owner);
      if (gestureGenerationRef.current !== generation) return;
      if (!refused || heldGesture?.phase !== "drag" || owner === null || !enabledRef.current) {
        setMobileHandGesture(null);
        return;
      }
      returnPreviewOwnerRef.current = owner;
      // A tap or long press made while the cast was pending is deliberate: it is
      // shown again once the return ends, whatever hover came in between.
      useUiStore.getState().suppressCardReturnPreview(owner, { restoreRequestsSince: releaseMark });
      setMobileHandGesture({ ...heldGesture, castReady: false, refused: true });
      glideTimerRef.current = setTimeout(() => {
        glideTimerRef.current = null;
        if (gestureGenerationRef.current === generation) setMobileHandGesture(null);
        releaseReturnPreview(owner);
      }, UNPLAYABLE_GLIDE_MS);
    };
    if (castObjectId == null) {
      settle(releasedAbovePlayLine);
      return;
    }
    // The submission owns the held pose and the auto-pass hold until it
    // settles: a card whose dispatch is still in flight is still held, and a
    // gesture that starts meanwhile claims a newer owner that this settlement
    // must not release.
    const pending = onReleaseToCast?.(castObjectId);
    if (!(pending instanceof Promise)) {
      settle(false);
      return;
    }
    setMobileHandGesture(heldGesture);
    void pending.then(
      (outcome) => settle(!!outcome && outcome.status === "refused"),
      () => settle(true),
    );
  }, [clearActiveCard, clearClickSuppression, clearHoldTimer, containerRef, dismissPreview, onReleaseToCast, releaseHold, releaseReturnPreview, setMobileHandGesture]);

  /** Cancel without a cast: a hidden tab, undo, session or prompt change must
   *  not send an action, and must not swallow the player's next real tap. */
  const cancelScrub = useCallback(() => {
    if (pointerIdRef.current !== null) finishScrub(false, false);
  }, [finishScrub]);

  useEffect(() => {
    return () => {
      gestureGenerationRef.current += 1;
      clearHoldTimer();
      clearActiveCard();
      clearClickSuppression();
      for (const owner of heldOwnersRef.current) {
        useUiStore.getState().releaseCardGestureHold(owner);
      }
      heldOwnersRef.current.clear();
      endGlide();
      setMobileHandGesture(null);
      if (scrubbingRef.current) dismissPreview();
    };
  }, [clearActiveCard, clearClickSuppression, clearHoldTimer, dismissPreview, endGlide, setMobileHandGesture]);

  // A second finger that lands anywhere else never reaches the hand's React
  // pointer stream. Observe contacts at the window while a gesture is live so
  // a touch on the battlefield still takes the hand's gesture away.
  useEffect(() => {
    if (!enabled || typeof window === "undefined") return;
    const onWindowPointerDown = (event: PointerEvent) => {
      if (pointerIdRef.current === null) return;
      if (event.pointerId === pointerIdRef.current) return;
      finishScrub(false);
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

  useEffect(() => {
    if (enabled) return;
    cancelScrub();
    // A glide already running ends with the surface: no held card on the desktop hand.
    endGlide();
    // So does the pose of a release still waiting on its dispatch. Its auto-pass
    // hold stays tied to the outcome (`settle` releases it); a newer generation
    // keeps the late settlement from starting a glide from stale geometry.
    // The generation is invalidated even when the pose is already gone: a settlement
    // that arrives after the hand is enabled again must not revive it.
    gestureGenerationRef.current += 1;
    if (useUiStore.getState().mobileHandGesture) setMobileHandGesture(null);
  }, [cancelScrub, enabled, endGlide, setMobileHandGesture]);

  // The cancellations the hand's pointer stream cannot see. The same sources
  // cancel a desktop gesture: undo, a session change, a prompt change and a
  // hidden tab. A submitted cast is not cancelled (its dispatch owns it): by
  // then no pointer, timer or preview is live here.
  useEffect(() => {
    if (!enabled) return;
    const unsubscribe = useGameStore.subscribe((next, prev) => {
      if (next.pendingUndoId !== prev.pendingUndoId && next.pendingUndoId !== null) {
        cancelScrub();
      }
      if (next.gameSessionGeneration !== prev.gameSessionGeneration) cancelScrub();
      if (next.waitingFor !== prev.waitingFor) cancelScrub();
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
  }, [cancelScrub, enabled]);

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
      if (card != null && !card.isConnected) finishScrub(false);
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
      const fireHold = () => {
        timerRef.current = null;
        // The card is acquired at the normal hold boundary even while a refusal holds previews
        // back; only the preview's visibility waits (see inspectAtPoint).
        const objectId = inspectAtPoint(x, y);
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
        : inspectAtPoint(event.clientX, event.clientY);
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
      finishScrub(releasedAbovePlayLine);
    },
    [finishScrub, updateGesture],
  );

  const onPointerCancel = useCallback(
    (event: ReactPointerEvent<HTMLElement>) => {
      if (pointerIdRef.current !== event.pointerId) return;
      finishScrub(false);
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
  };
}
