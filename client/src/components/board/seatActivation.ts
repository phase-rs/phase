import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";

export const COPIED_SURFACES = "[data-permanent-card], [data-grouped-ids], [data-object-id], [data-command-dock]";
export const PRESS_TARGET = `${COPIED_SURFACES}, a, button, input, select, textarea, [tabindex], [role="button"]`;

/** The artwork under a finger can be replaced while its button or permanent retains capture. */
export function pressIdentity(control: Element) {
  const object = control.closest<HTMLElement>(COPIED_SURFACES);
  return {
    control, object,
    id: object?.dataset.objectId ?? object?.dataset.permanentCard,
    incarnation: object?.dataset.objectIncarnation,
    group: object?.dataset.groupedIds,
    occurrences: object?.dataset.groupedOccurrences,
  };
}

export type PressIdentity = ReturnType<typeof pressIdentity>;

/** A still picture snapshots authority at paint; a direct press snapshots it at pointerdown. */
export function seatAuthority(content: HTMLElement, seat: HTMLElement) {
  const seatId = seat.dataset.playSurface;
  const { gameSessionGeneration, rewindCount, viewerInteraction, waitingFor } = useGameStore.getState();
  const { activePlayerId, isSpectator } = useMultiplayerStore.getState();
  return (origin: PressIdentity | undefined, target: Element | null) => {
    const game = useGameStore.getState();
    const viewer = useMultiplayerStore.getState();
    if (game.gameSessionGeneration !== gameSessionGeneration || game.rewindCount !== rewindCount
      || game.waitingFor !== waitingFor || game.viewerInteraction !== viewerInteraction || game.pendingUndoId !== null
      || viewer.activePlayerId !== activePlayerId || viewer.isSpectator !== isSpectator
      || content.parentElement !== seat || seat.dataset.playSurface !== seatId || !target || !seat.contains(target)) return false;
    const control = target.closest(PRESS_TARGET);
    if (!origin) return !control || !content.contains(control);
    if (control !== origin.control || control.closest(COPIED_SURFACES) !== origin.object) return false;
    const data = origin.object?.dataset;
    return (data?.objectId ?? data?.permanentCard) === origin.id
      && data?.objectIncarnation === origin.incarnation && data?.groupedIds === origin.group
      && data?.groupedOccurrences === origin.occurrences;
  };
}

/** No pointer ID on a compatibility click: only a unique release is authoritative. */
export function uniqueRelease<T extends { released: boolean }>(presses: Iterable<T>): T | undefined | null {
  let match: T | undefined;
  for (const press of presses) {
    if (!press.released) continue;
    if (match) return null;
    match = press;
  }
  return match;
}

interface LivePress {
  content: HTMLElement;
  origin: PressIdentity;
  current: ReturnType<typeof seatAuthority>;
  capture: Element | null;
}

interface Activation {
  id: number;
  live: LivePress | null;
  released: boolean;
  expiry?: number;
}

// Pointer IDs are window-wide, not seat-wide. Listen only while an activation
// is outstanding. A cancelled press retains its ID, not the unmounted seat,
// until the physical lift/cancel or the next down reusing that pointer.
const active = new Map<number, Activation>();
// dblclick is a separate MouseEvent, often without a pointer ID, after
// both clicks have retired their presses. Bind the pair to its control.
const clicks = new WeakMap<Element, { first: LivePress; paired: boolean }>();
let listeners: AbortController | undefined;
let cancelling: Event | undefined;

function forget(press: Activation) {
  window.clearTimeout(press.expiry);
  if (active.get(press.id) !== press) return;
  active.delete(press.id);
  if (!active.size) {
    listeners?.abort();
    listeners = undefined;
  }
}

function reject(press: Activation) {
  const live = press.live;
  if (!live) return;
  press.live = null;
  const control = live.origin.control;
  clicks.delete(control);
  const capture = live.capture ?? control;
  if (capture.hasPointerCapture?.(press.id)) capture.releasePointerCapture(press.id);
  const cancel = new PointerEvent("pointercancel", { bubbles: true, pointerId: press.id });
  cancelling = cancel;
  control.dispatchEvent(cancel);
  cancelling = undefined;
}

function onNativeEnd(event: MouseEvent) {
  if (event === cancelling) return;
  const target = event.target instanceof Element ? event.target : null;
  // The picture queues its own events. Only the corresponding dispatch to
  // the live seat (or a native capture routing past the copy) ends a press.
  if (target?.closest("[data-seat-hold]")) return;
  const click = event.type === "click";
  const compatible = click && !("pointerId" in event);
  const press = compatible ? uniqueRelease(active.values()) : active.get((event as PointerEvent).pointerId ?? 0);
  // A programmatic click elsewhere is not the compatibility click of
  // this seat. In particular it must not consume a pending release from a
  // DIFFERENT seat - e.g. a keyboard Enter/Space click on one seat's control,
  // arriving while another seat's touch release is still within its grace
  // window, must not preventDefault/reject that unrelated click (Sol review
  // finding 3). An ambiguous match (`press === null`) has no single origin to
  // compare, so it falls through unchanged to the existing noise-suppression
  // below.
  if (compatible) {
    const surface = target?.closest("[data-play-surface]");
    if (!surface || (press && press.live && press.live.content.parentElement !== surface)) return;
  }
  if (press === undefined) return;
  if (press === null) {
    event.preventDefault();
    event.stopImmediatePropagation();
    return;
  }
  if (event.type === "pointercancel") {
    forget(press);
    return;
  }
  const live = press.live;
  // An uncaptured drag may legitimately end off the card. Validate the
  // source in that case; a click must always land on the original control.
  const at = live && !click && !live.capture && !live.origin.control.contains(target) ? live.origin.control : target;
  if (!live || !live.current(live.origin, at)) {
    event.preventDefault();
    event.stopImmediatePropagation();
    reject(press);
  }
  // A cancellation handler can synchronously start a new press with the
  // same pointer ID. Never arm a timer or retire that newer activation.
  if (active.get(press.id) !== press) return;
  if (click) {
    if (press.live) {
      const control = press.live.origin.control;
      const pair = clicks.get(control);
      if (event.detail === 1) clicks.set(control, { first: press.live, paired: false });
      else if (event.detail === 2 && pair && pair.first.current(pair.first.origin, target)) pair.paired = true;
      else clicks.delete(control);
    }
    forget(press);
  } else {
    window.clearTimeout(press.expiry);
    press.released = true;
    // A compatibility click can follow the lift well after the picture's
    // grace period. A drag with no click must not keep its seat alive.
    press.expiry = window.setTimeout(() => forget(press), 1000);
  }
}

function watchWindow() {
  if (listeners) return;
  listeners = new AbortController();
  const options = { capture: true, signal: listeners.signal };
  window.addEventListener("pointerdown", (event) => {
    if (event.target instanceof Element && event.target.closest("[data-seat-hold]")) return;
    const old = active.get(event.pointerId ?? 0);
    if (!old) return;
    if (!old.released) reject(old);
    forget(old);
  }, options);
  window.addEventListener("gotpointercapture", (event) => {
    const live = active.get(event.pointerId)?.live;
    if (live && event.target instanceof Element) live.capture = event.target;
  }, options);
  window.addEventListener("pointerup", onNativeEnd, options);
  window.addEventListener("pointercancel", onNativeEnd, options);
  window.addEventListener("click", onNativeEnd, options);
}

/** Both direct and replayed presses cross this listener before the control's handlers. */
export function trackSeatActivations(content: HTMLElement) {
  const down = (event: PointerEvent) => {
    const seat = content.parentElement;
    const control = event.target instanceof Element && event.target.closest(PRESS_TARGET);
    if (!seat || !control || !content.contains(control)) return;
    const id = event.pointerId ?? 0;
    // Window capture retired the previous owner. If another down arrived
    // during this event's propagation, the nested (newer) press wins.
    if (active.has(id)) {
      event.preventDefault();
      event.stopImmediatePropagation();
      return;
    }
    if (clicks.get(control)?.paired) clicks.delete(control);
    watchWindow();
    active.set(id, {
      id, released: false,
      live: { content, origin: pressIdentity(control), current: seatAuthority(content, seat), capture: null },
    });
  };
  const doubleClick = (event: MouseEvent) => {
    const target = event.target instanceof Element ? event.target : null;
    const control = target?.closest(PRESS_TARGET);
    if (!control) return;
    const pair = clicks.get(control);
    clicks.delete(control);
    if (pair?.paired && pair.first.current(pair.first.origin, target)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  content.addEventListener("pointerdown", down, true);
  content.addEventListener("dblclick", doubleClick, true);
  return {
    cancel(id: number) {
      const press = active.get(id);
      if (press?.live?.content !== content) return false;
      reject(press);
      return true;
    },
    cancelStale() {
      for (const press of active.values()) {
        const live = press.live;
        if (!press.released && live?.content === content && !live.current(live.origin, live.origin.control)) reject(press);
      }
    },
    dispose() {
      content.removeEventListener("pointerdown", down, true);
      content.removeEventListener("dblclick", doubleClick, true);
      for (const press of active.values()) {
        if (press.live?.content !== content) continue;
        if (press.released) press.live = null;
        else reject(press);
      }
    },
  };
}
