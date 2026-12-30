import { useGameStore } from "../stores/gameStore.ts";
import { useMultiplayerStore } from "../stores/multiplayerStore.ts";
import { newCardGestureHoldOwner, useUiStore } from "../stores/uiStore.ts";
import { cardsInMotion, cardsInMotionNow, MAX_MEASURE_FRAMES, watchBoardMotion } from "../hooks/useLiveElementRects.ts";
import { movedPastPanStart } from "./cardGesture/release.ts";

export interface AimPoint { readonly x: number; readonly y: number }
export interface AimLine { readonly from: AimPoint; readonly to: AimPoint; readonly valid: boolean }

interface AimGesture {
  readonly fresh: () => boolean;
  readonly starts: (offset: AimPoint) => boolean;
  readonly accepts: (point: AimPoint, lift?: PointerEvent) => boolean;
  readonly drop: (point: AimPoint) => void | Promise<void>;
  readonly show: (line: AimLine | null) => void;
  readonly resumeHover?: (point: AimPoint) => void;
  readonly scroll?: HTMLElement | null;
  /** A card owns its click and Escape until the press becomes an aim. */
  readonly sharesPress?: boolean;
  readonly holds: Set<string>;
}

interface AimPress {
  readonly pointerId: number;
  readonly clientX: number;
  readonly clientY: number;
}

/** How long after a lift its click may still come. */
const LATE_CLICK_MS = 1000;

/** A chord can release the primary button in a pointermove, before the final pointerup. */
function primaryLifted(e: PointerEvent): boolean {
  return (e.buttons & 1) === 0;
}

/** Drop the click that the lift of press `pointerId` causes, however late the lift is. */
function dropClickOf(pointerId: number, alreadyLifted: boolean, onLift?: (event: PointerEvent) => void) {
  let timer: number | undefined;
  let lastLiftWasOurs = false;
  const stop = () => {
    window.clearTimeout(timer);
    window.removeEventListener("click", click, true);
    window.removeEventListener("pointermove", lift, true);
    window.removeEventListener("pointerup", lift, true);
    window.removeEventListener("pointercancel", stopOwn, true);
    window.removeEventListener("pointerdown", stopOwn, true);
  };
  const arm = () => {
    lastLiftWasOurs = true;
    window.removeEventListener("pointermove", lift, true);
    timer = window.setTimeout(stop, LATE_CLICK_MS);
  };
  const click = (e: MouseEvent) => {
    // A keyboard click has no detail; legacy compatibility clicks carry no pointer id.
    if (timer === undefined || e.detail === 0) return;
    if ("pointerId" in e && typeof e.pointerId === "number" && e.pointerId > 0
      ? e.pointerId !== pointerId : !lastLiftWasOurs) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    stop();
  };
  const lift = (e: PointerEvent) => {
    if (e.pointerId === pointerId) {
      if (timer === undefined && primaryLifted(e)) {
        arm();
        onLift?.(e);
      }
    } else if (e.type === "pointerup") {
      lastLiftWasOurs = false;
    }
  };
  const stopOwn = (e: PointerEvent) => { if (e.pointerId === pointerId) stop(); };
  window.addEventListener("click", click, true);
  window.addEventListener("pointerup", lift, true);
  window.addEventListener("pointercancel", stopOwn, true);
  window.addEventListener("pointerdown", stopOwn, true);
  if (alreadyLifted) arm();
  else window.addEventListener("pointermove", lift, true);
}

/** Follow an arrow gesture, not a moving card. The drop uses pointerup, not the last sample. */
export function startAimGesture(press: AimPress, gesture: AimGesture): (() => void) | null {
  const { pointerId } = press;
  const { holds, scroll, sharesPress = false } = gesture;
  const from = { x: press.clientX, y: press.clientY };
  let owner: string | null = null;
  let pointer: AimPoint = from;
  let frame: number | null = null;
  let motionFrame: number | null = null;
  let motionFrames = 0;
  let ended = false;
  let unwatch: (() => void) | null = null;
  let lineValid: boolean | null = null;

  const fresh = () => gesture.fresh() && useGameStore.getState().pendingUndoId === null
    && !useUiStore.getState().boardChoiceLayerActive && !document.hidden;
  if (!fresh()) return null;

  let claimed: string | null = null;
  const release = () => {
    if (owner !== null && holds.delete(owner)) useUiStore.getState().releaseCardGestureHold(owner);
  };
  const detach = (end: "cancelled" | "lost" | "missed" | "dropped") => {
    ended = true;
    if (frame !== null) cancelAnimationFrame(frame);
    if (motionFrame !== null) cancelAnimationFrame(motionFrame);
    window.removeEventListener("pointermove", move, true);
    window.removeEventListener("pointerup", up, true);
    window.removeEventListener("pointercancel", pointerCancel, true);
    window.removeEventListener("lostpointercapture", pointerCancel, true);
    window.removeEventListener("pointerdown", secondPointer, true);
    window.removeEventListener("blur", cancel);
    if (claimed === null) window.removeEventListener("keydown", key, true);
    document.removeEventListener("visibilitychange", visibility);
    unsubscribeGame();
    unsubscribeUi();
    unsubscribeSeat?.();
    unwatch?.();
    if (sharesPress && owner !== null) {
      useUiStore.getState().dismissPreview();
      // A pointer the browser took away sends no click.
      if (end !== "lost") dropClickOf(pointerId, end !== "cancelled", claimed === null ? undefined : (lift) => {
        if (fresh()) gesture.resumeHover?.(lift);
      });
    }
    if (end !== "dropped" || !sharesPress) gesture.show(null);
  };
  const end = (how: "cancelled" | "lost" | "missed", hover?: AimPoint) => {
    if (ended) return;
    detach(how);
    release();
    if (hover && gesture.resumeHover && owner !== null && fresh()) gesture.resumeHover(hover);
  };
  const cancel = () => end("cancelled");
  const scrollAtEdge = () => {
    if (!scroll || ended) return;
    const { top, bottom } = scroll.getBoundingClientRect();
    const direction = pointer.y < top + 36 ? -1 : pointer.y > bottom - 36 ? 1 : 0;
    if (direction) {
      const previous = scroll.scrollTop;
      scroll.scrollTop += direction * 8;
      if (scroll.scrollTop !== previous) gesture.show({ from, to: pointer, valid: gesture.accepts(pointer) });
    }
    frame = requestAnimationFrame(scrollAtEdge);
  };
  const offset = (to: AimPoint) => ({ x: to.x - from.x, y: to.y - from.y });
  /** Re-hit-test the resting pointer when the board, or what the gesture offers, moves under it. */
  const recheck = () => {
    if (ended || owner === null) return;
    if (!fresh()) { cancel(); return; }
    const valid = gesture.accepts(pointer);
    if (valid === lineValid) return;
    lineValid = valid;
    gesture.show({ from, to: pointer, valid });
  };
  const followMotion = () => {
    motionFrame = null;
    if (ended || owner === null) return;
    motionFrames += 1;
    recheck();
    if (!ended && motionFrames < MAX_MEASURE_FRAMES && cardsInMotionNow()) {
      motionFrame = requestAnimationFrame(followMotion);
    } else {
      motionFrames = 0;
    }
  };
  const scheduleMotion = (woke = false) => {
    if (motionFrame !== null || ended || owner === null || (!woke && !cardsInMotion())) return;
    motionFrames = 0;
    motionFrame = requestAnimationFrame(followMotion);
  };
  const wake = () => {
    recheck();
    // Native motion may have started after this frame cached an idle answer.
    scheduleMotion(true);
  };
  const move = (e: PointerEvent) => {
    if (e.pointerId !== pointerId) return;
    if (sharesPress && primaryLifted(e)) { end("missed", e); return; }
    if (!fresh()) { cancel(); return; }
    pointer = { x: e.clientX, y: e.clientY };
    if (owner === null) {
      if (!gesture.starts(offset(pointer))) return;
      owner = newCardGestureHoldOwner();
      holds.add(owner);
      useUiStore.getState().acquireCardGestureHold(owner, { hidesPreview: true });
      if (sharesPress) unwatch = watchBoardMotion({ wake, wakeAnimated: wake, wakeSettled: wake });
    }
    if (e.cancelable) e.preventDefault();
    if (scroll && frame === null) frame = requestAnimationFrame(scrollAtEdge);
    const valid = gesture.accepts(pointer);
    lineValid = valid;
    gesture.show({ from, to: pointer, valid });
    if (sharesPress) scheduleMotion();
  };
  const up = (e: PointerEvent) => {
    if (e.pointerId !== pointerId || (sharesPress && !primaryLifted(e))) return;
    const to = { x: e.clientX, y: e.clientY };
    const submit = owner !== null && (!sharesPress || e.button === 0)
      && movedPastPanStart(offset(to)) && fresh() && gesture.accepts(to, e);
    if (!submit) { end("missed", to); return; }
    detach("dropped");
    if (sharesPress) release();
    if (sharesPress) {
      try { void gesture.drop(to); } finally { gesture.show(null); }
    } else {
      try { void Promise.resolve(gesture.drop(to)).then(release, release); } catch { release(); }
    }
  };
  const pointerCancel = (e: PointerEvent) => {
    if (e.pointerId !== pointerId) return;
    // Losing capture can still produce a click on lift. A normal pointerup has
    // already detached this listener before the browser releases capture.
    end(e.type === "pointercancel" ? "lost" : "cancelled");
  };
  const secondPointer = (e: PointerEvent) => { if (e.pointerId !== pointerId) cancel(); };
  // Escape belongs to this drag, including its repeats, until the key comes up.
  const key = (e: KeyboardEvent) => {
    const code = e.code || e.key;
    if (claimed !== null) {
      if (code !== claimed) return;
      if (!e.repeat) { endClaim(); return; }
    } else {
      if (e.key !== "Escape" || (sharesPress && owner === null)) return;
      claimed = code;
      window.addEventListener("keyup", keyUp, true);
      cancel();
    }
    e.preventDefault();
    e.stopImmediatePropagation();
  };
  const keyUp = (e: KeyboardEvent) => { if ((e.code || e.key) === claimed) endClaim(); };
  const endClaim = () => {
    window.removeEventListener("keydown", key, true);
    window.removeEventListener("keyup", keyUp, true);
  };
  const visibility = () => { if (document.hidden) cancel(); };
  const recheckOnStoreChange = () => {
    if (ended) return;
    if (!sharesPress || lineValid === null) {
      if (!fresh()) cancel();
      return;
    }
    // Reset Blocks can change the offer without moving the pointer or board.
    recheck();
    scheduleMotion();
  };
  const unsubscribeGame = useGameStore.subscribe(recheckOnStoreChange);
  const unsubscribeUi = useUiStore.subscribe(recheckOnStoreChange);
  const unsubscribeSeat = sharesPress ? useMultiplayerStore.subscribe((next, prev) => {
    if (next.actionPending !== prev.actionPending || next.activePlayerId !== prev.activePlayerId
      || next.isSpectator !== prev.isSpectator) recheckOnStoreChange();
  }) : undefined;
  window.addEventListener("pointermove", move, { capture: true, passive: false });
  window.addEventListener("pointerup", up, true);
  window.addEventListener("pointercancel", pointerCancel, true);
  window.addEventListener("lostpointercapture", pointerCancel, true);
  window.addEventListener("pointerdown", secondPointer, true);
  window.addEventListener("blur", cancel);
  window.addEventListener("keydown", key, true);
  document.addEventListener("visibilitychange", visibility);
  return cancel;
}
