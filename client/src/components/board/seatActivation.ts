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
let listeners: AbortController | undefined;
let cancelling: Event | undefined;

function forget(press: Activation) {
  window.clearTimeout(press.expiry);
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
  // this seat. In particular it must not consume a pending release.
  if (compatible && !target?.closest("[data-play-surface]")) return;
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
  if (click) forget(press);
  else {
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
    watchWindow();
    const id = event.pointerId ?? 0;
    active.set(id, {
      id, released: false,
      live: { content, origin: pressIdentity(control), current: seatAuthority(content, seat), capture: null },
    });
  };
  content.addEventListener("pointerdown", down, true);
  return {
    cancel(id: number) {
      const press = active.get(id);
      if (press?.live?.content !== content) return false;
      reject(press);
      return true;
    },
    cancelHeld() {
      for (const press of active.values()) {
        if (press.live?.content === content && !press.released) reject(press);
      }
    },
    dispose() {
      content.removeEventListener("pointerdown", down, true);
      for (const press of active.values()) {
        if (press.live?.content !== content) continue;
        if (press.released) press.live = null;
        else reject(press);
      }
    },
  };
}
