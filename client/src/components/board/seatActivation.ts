import type { ObjectIncarnationRef } from "../../adapter/types.ts";
import { type GameStore, useGameStore } from "../../stores/gameStore.ts";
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

// A fresh projection replaces both objects even for Show AI Hand. The digest
// identifies prompt content, while the window and slot IDs distinguish
// successive decisions with identical content (including priority window 0).
function decisionIdentity(game: ReturnType<typeof useGameStore.getState>) {
  const state = game.gameState;
  const derived = state?.derived;
  if (!derived?.waiting_for_identity || state?.waiting_for !== game.waitingFor) return null;
  const viewer = game.viewerInteraction;
  const ids = viewer?.interactionIds?.length ? viewer.interactionIds
    : viewer?.opportunities?.map((opportunity) => opportunity.interactionId) ?? [];
  const windowId = derived.priority_window_identity;
  // A preference such as a phase stop raises state_revision without changing
  // the decision; the prompt identity and rewind count identify it instead.
  return JSON.stringify([
    derived.waiting_for_identity, windowId, ids,
    // The restored projection already has new IDs before the separate
    // rewind notice arrives. Without them, a rewind invalidates the press.
    viewer?.interactionIds?.length ? null : game.rewindCount,
    viewer?.canSubmit, viewer?.authorizedSubmitters,
  ]);
}

export interface SeatAuthority {
  (origin: PressIdentity | undefined, target: Element | null): boolean;
  /** Continue this press on the new decision its own touch opened. */
  carryDecision(before: string | null, after: string | null): boolean;
}

/** A still picture snapshots authority at paint; a direct press snapshots it at pointerdown. */
export function seatAuthority(content: HTMLElement, seat: HTMLElement): SeatAuthority {
  const seatId = seat.dataset.playSurface;
  const initial = useGameStore.getState();
  const { gameSessionGeneration, rewindCount, viewerInteraction, waitingFor } = initial;
  let decision = decisionIdentity(initial);
  const { activePlayerId, isSpectator } = useMultiplayerStore.getState();
  const authority = (origin: PressIdentity | undefined, target: Element | null) => {
    const game = useGameStore.getState();
    const viewer = useMultiplayerStore.getState();
    if (game.gameSessionGeneration !== gameSessionGeneration
      || game.pendingUndoId !== null
      || (decision === null
        ? game.rewindCount !== rewindCount || game.waitingFor !== waitingFor || game.viewerInteraction !== viewerInteraction
        : decisionIdentity(game) !== decision)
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
  return Object.assign(authority, {
    carryDecision(before: string | null, after: string | null): boolean {
      // A press with no identity keeps today's rewind/prompt/viewer checks; only
      // the decision moves, and only from the one this press began on.
      if (decision === null || after === null || decision !== before) return false;
      decision = after;
      return true;
    },
  });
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
  current: SeatAuthority;
  capture: Element | null;
  owner: PressIdentity | null;
  path: Element[];
  pointerType: string;
  isPrimary: boolean;
  button: number;
  ownTouchCarried: boolean;
}

/** The element that received the down and its ancestors, nearest first. */
export function pressPath(target: Element): Element[] {
  const path: Element[] = [];
  for (let node: Element | null = target; node; node = node.parentElement) path.push(node);
  return path;
}

const pressCancels = new WeakSet<Event>();

/** Whether a synthetic cancellation came from the shared press-cancel builder. */
export function isPressCancel(event: Event): boolean {
  return pressCancels.has(event);
}

export interface PressCancelSource {
  pointerId: number;
  pointerType: string;
  isPrimary: boolean;
  button: number;
}

/**
 * Builds and sends a press's synthetic pointercancel: to the element that
 * received the down, and when that element has left the page, a second event
 * to the first recorded path element still connected so whoever heard the
 * down hears this too. A connected element's event already bubbles through
 * its ancestors; when only the innermost was detached, the first event reaches
 * it and the second reaches the control and everything above it.
 */
export function sendPressCancel(
  path: readonly Element[],
  { pointerId, pointerType, isPrimary, button }: PressCancelSource,
  beforeDispatch?: (event: PointerEvent) => void,
): void {
  const target = path[0];
  if (!target) return;
  const send = (element: Element) => {
    const cancel = new PointerEvent("pointercancel", { bubbles: true, pointerId, pointerType, isPrimary, button });
    pressCancels.add(cancel);
    beforeDispatch?.(cancel);
    element.dispatchEvent(cancel);
  };
  send(target);
  if (!target.isConnected) {
    const connected = path.find((element) => element.isConnected);
    if (connected) send(connected);
  }
}

/** Whether an event lands where the press may end: its source, or a containing owner that captured it. */
function mayEnd(live: LivePress, target: Element | null): boolean {
  return live.current(live.origin, target)
    || (live.owner !== null
      && live.current(live.origin, live.origin.control)
      && live.current(live.owner, target));
}

// A cancelled press must still reject a late compatibility click without
// holding the unmounted seat or its controls alive.
const destinations = new WeakMap<Element, symbol>();
function destinationOf(control: Element) {
  let key = destinations.get(control);
  if (!key) {
    key = Symbol();
    destinations.set(control, key);
  }
  return key;
}

interface Activation {
  id: number;
  destination: symbol;
  ownerDestination?: symbol;
  seatId: string | undefined;
  live: LivePress | null;
  released: boolean;
  expiry?: number;
}

// Pointer IDs are window-wide, not seat-wide. Listen only while an activation
// is outstanding. A cancelled press retains its ID, not the unmounted seat,
// until the physical lift/cancel or the next down reusing that pointer.
const active = new Map<number, Activation>();
// A touch whose outcome has not arrived yet: the pointer's next touch replaces
// it, which unsubscribes the stale note.
const pendingOwnTouches = new Map<number, () => void>();
// The press that owned the pointer when an event arrived, before handlers can reuse its ID.
const owners = new WeakMap<Event, Activation>();
// dblclick is a separate MouseEvent, often without a pointer ID, after
// both clicks have retired their presses. Bind the pair to its control.
const clicks = new WeakMap<Element, { first: LivePress; paired: boolean }>();
let listeners: AbortController | undefined;
let cancelling: Event | undefined;
// Still pictures whose pointer end the guard consumed before it could reach them.
const consumedEndListeners = new Set<(event: MouseEvent) => void>();

/** Tells a picture when the guard consumed its pointer's end before any picture listener heard it. */
export function onConsumedEnd(listener: (event: MouseEvent) => void, signal: AbortSignal): void {
  if (signal.aborted) return;
  consumedEndListeners.add(listener);
  signal.addEventListener("abort", () => consumedEndListeners.delete(listener), { once: true });
}

/**
 * Whether the single transition was this touch's own priority decision and
 * nothing else. Each fact rules out a snapshot that also carried another
 * action:
 * - priority_window_identity rises by exactly one per applied action that
 *   opens a new ordinary Priority decision, the same for every player; a jump
 *   means an opponent's action arrived in the same snapshot, so carrying the
 *   press would answer a decision the player never saw;
 * - waiting_for_identity must stay the same non-empty prompt, or the touch
 *   moved the player to a different question;
 * - turn, active player and phase must not move, and the viewer's rewind and
 *   submit authority must not change, or the press would act on a board or
 *   authority the player was never shown;
 * - the event batch must name this card's touch and contain neither a pass nor
 *   a stack resolution. The commit replaces `events` with the action's own
 *   batch, so a pass or resolution there means other progress arrived in the
 *   same snapshot even when the window and prompt look unchanged;
 * - every stack entry must remain at the bottom in the same order, at least one
 *   new entry must have appeared, and every new entry must come from the
 *   touched card. Only the card's own trigger(s) may have been added; an entry
 *   from any other source means something else happened.
 */
function isOwnTouchTransition(before: GameStore, after: GameStore, target: ObjectIncarnationRef): boolean {
  const beforeState = before.gameState;
  const afterState = after.gameState;
  if (!beforeState || !afterState) return false;
  const beforeDerived = beforeState.derived;
  const afterDerived = afterState.derived;
  const beforeWindow = beforeDerived?.priority_window_identity;
  const afterWindow = afterDerived?.priority_window_identity;
  if (typeof beforeWindow !== "number" || typeof afterWindow !== "number" || afterWindow !== beforeWindow + 1) return false;
  const prompt = beforeDerived?.waiting_for_identity;
  if (!prompt || afterDerived?.waiting_for_identity !== prompt) return false;
  if (beforeState.turn_number !== afterState.turn_number
    || beforeState.active_player !== afterState.active_player
    || beforeState.phase !== afterState.phase) return false;
  const rewind = (state: GameStore) =>
    state.viewerInteraction?.interactionIds?.length ? null : state.rewindCount;
  if (rewind(before) !== rewind(after)
    || before.viewerInteraction?.canSubmit !== after.viewerInteraction?.canSubmit
    || JSON.stringify(before.viewerInteraction?.authorizedSubmitters)
      !== JSON.stringify(after.viewerInteraction?.authorizedSubmitters)) return false;
  const events = after.events;
  if (!Array.isArray(events)) return false;
  if (!events.some((event) => event.type === "ObjectTouched" && event.data.object_id === target.object_id)) return false;
  if (events.some((event) => event.type === "PriorityPassed" || event.type === "StackResolved")) return false;
  if (afterState.stack.length <= beforeState.stack.length) return false;
  if (!beforeState.stack.every((entry, index) => afterState.stack[index]?.id === entry.id)) return false;
  return afterState.stack
    .slice(beforeState.stack.length)
    .every((entry) => entry.source_id === target.object_id);
}

interface OwnTouchTransition {
  before: GameStore;
  after: GameStore;
}

/**
 * Record the decision changes after `pointerId` sends a touch of `target` and
 * return the callback for its outcome. The press may start after the touch was
 * sent, so it is looked up when the outcome arrives. Only an applied touch, one
 * transition, that transition still being the store's present game state, and
 * that transition being the touch's own decision change alone let the press
 * continue on the new decision. The press itself must be on the same card
 * incarnation the touch named — the same pointer can touch another card while
 * held, and an old hover's outcome can arrive after a new press elsewhere — and
 * a press is carried at most once, so a second touch during the same press
 * cannot move its decision again.
 */
export function noteOwnTouch(pointerId: number, target: ObjectIncarnationRef): (applied: boolean) => void {
  pendingOwnTouches.get(pointerId)?.();
  const transitions: OwnTouchTransition[] = [];
  let previous = decisionIdentity(useGameStore.getState());
  let settled = false;
  const unsubscribe = useGameStore.subscribe((state, before) => {
    const after = decisionIdentity(state);
    if (after === previous) return;
    transitions.push({ before, after: state });
    previous = after;
  });
  const stop = () => {
    if (settled) return;
    settled = true;
    unsubscribe();
    if (pendingOwnTouches.get(pointerId) === stop) pendingOwnTouches.delete(pointerId);
  };
  pendingOwnTouches.set(pointerId, stop);
  return (applied: boolean) => {
    if (settled) return;
    stop();
    if (!applied || transitions.length !== 1) return;
    const transition = transitions[0]!;
    if (transition.after.gameState !== useGameStore.getState().gameState) return;
    if (!isOwnTouchTransition(transition.before, transition.after, target)) return;
    const live = active.get(pointerId)?.live;
    if (!live || live.ownTouchCarried) return;
    const card = live.origin.control.closest<HTMLElement>("[data-permanent-card]");
    if (!card
      || card.dataset.permanentCard !== String(target.object_id)
      || card.dataset.objectIncarnation !== String(target.incarnation)) return;
    if (live.current.carryDecision(
      decisionIdentity(transition.before),
      decisionIdentity(transition.after),
    )) live.ownTouchCarried = true;
  };
}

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
  clicks.delete(live.origin.control);
  if (live.owner) clicks.delete(live.owner.control);
  const capture = live.capture ?? live.origin.control;
  if (capture.hasPointerCapture?.(press.id)) capture.releasePointerCapture(press.id);
  try {
    sendPressCancel(live.path, {
      pointerId: press.id,
      pointerType: live.pointerType,
      isPrimary: live.isPrimary,
      button: live.button,
    }, (event) => { cancelling = event; });
  } finally {
    cancelling = undefined;
  }
}

function endPress(press: Activation, event: MouseEvent, target: Element | null) {
  if (event.type === "pointercancel") {
    forget(press);
    return false;
  }
  let stopped = false;
  const click = event.type === "click";
  const live = press.live;
  // An uncaptured drag may legitimately end off the card. Validate the
  // source in that case; a click must always land on the original control.
  const at = live && !click && !live.capture && !live.origin.control.contains(target) ? live.origin.control : target;
  if (!live || !mayEnd(live, at)) {
    event.preventDefault();
    event.stopImmediatePropagation();
    stopped = true;
    reject(press);
  }
  // A cancellation handler can synchronously start a new press with the
  // same pointer ID. Never arm a timer or retire that newer activation.
  if (active.get(press.id) !== press) return stopped;
  if (click) {
    if (press.live) {
      const landed = target?.closest(PRESS_TARGET) ?? press.live.origin.control;
      const pair = clicks.get(landed);
      if (event.detail === 1) clicks.set(landed, { first: press.live, paired: false });
      else if (event.detail === 2 && pair && mayEnd(pair.first, target)) pair.paired = true;
      else clicks.delete(landed);
    }
    forget(press);
  } else {
    window.clearTimeout(press.expiry);
    press.released = true;
    // A compatibility click can follow the lift well after the picture's
    // grace period. A drag with no click must not keep its seat alive.
    press.expiry = window.setTimeout(() => forget(press), 1000);
  }
  return stopped;
}

function onNativeEnd(event: MouseEvent) {
  if (event === cancelling) return;
  const target = event.target instanceof Element ? event.target : null;
  // The picture queues its own events. Only the corresponding dispatch to
  // the live seat (or a native capture routing past the copy) ends a press.
  if (target?.closest("[data-seat-hold]")) return;
  const click = event.type === "click";
  const compatible = click && !("pointerId" in event);
  if (compatible && event.detail === 0) return;
  const surface = target?.closest<HTMLElement>("[data-play-surface]");
  if (compatible && !surface) return;
  const compatibilityRelease = () => {
    const control = target?.closest(PRESS_TARGET);
    const key = control && destinations.get(control);
    const pending = [...active.values()].filter(({ released, live, seatId }) =>
      released && (live ? live.content.parentElement === surface : seatId === surface?.dataset.playSurface));
    if (!pending.length) return undefined;
    // An unmatched release cannot authorize a replacement control.
    return uniqueRelease(pending.filter((candidate) =>
      candidate.destination === key || (key !== undefined && candidate.ownerDestination === key))) ?? null;
  };
  const press = compatible ? compatibilityRelease() : active.get((event as PointerEvent).pointerId ?? 0);
  if (press === undefined) return;
  if (press === null) {
    event.preventDefault();
    event.stopImmediatePropagation();
    return;
  }
  const stopped = endPress(press, event, target);
  if (stopped && (event.type === "pointerup" || event.type === "pointercancel")) {
    for (const listener of [...consumedEndListeners]) listener(event);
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
    const press = active.get(event.pointerId);
    const live = press?.live;
    if (!press || !live || !(event.target instanceof Element)) return;
    live.capture = event.target;
    const control = event.target.closest(PRESS_TARGET);
    const owner = control && control !== live.origin.control && control.contains(live.origin.control) ? control : null;
    live.owner = owner ? pressIdentity(owner) : null;
    press.ownerDestination = owner ? destinationOf(owner) : undefined;
  }, options);
  window.addEventListener("pointerup", onNativeEnd, options);
  window.addEventListener("pointercancel", onNativeEnd, options);
  window.addEventListener("click", onNativeEnd, options);
}

export interface SeatActivationTracker {
  claim(event: PointerEvent): void;
  capturedByOwner(id: number, target: Element | null): boolean;
  finish(event: PointerEvent): boolean;
  finishRejected(event: PointerEvent): boolean;
  cancel(id: number, end?: PointerEvent): boolean;
  cancelStale(): void;
  dispose(): void;
}

/** Both direct and replayed presses cross this listener before the control's handlers. */
export function trackSeatActivations(content: HTMLElement): SeatActivationTracker {
  const down = (event: PointerEvent) => {
    const seat = content.parentElement;
    const target = event.target instanceof Element ? event.target : null;
    const control = target?.closest(PRESS_TARGET);
    if (!seat || !target || !control || !content.contains(control)) return;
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
      id, seatId: seat.dataset.playSurface, destination: destinationOf(control), released: false,
      live: {
        content, origin: pressIdentity(control), current: seatAuthority(content, seat), capture: null, owner: null,
        path: pressPath(target), pointerType: event.pointerType, isPrimary: event.isPrimary, button: event.button,
        ownTouchCarried: false,
      },
    });
  };
  const doubleClick = (event: MouseEvent) => {
    const target = event.target instanceof Element ? event.target : null;
    const control = target?.closest(PRESS_TARGET);
    if (!control) return;
    const pair = clicks.get(control);
    clicks.delete(control);
    if (pair?.paired && mayEnd(pair.first, target)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  content.addEventListener("pointerdown", down, true);
  content.addEventListener("dblclick", doubleClick, true);
  return {
    claim(event: PointerEvent) {
      if (owners.has(event)) return;
      const press = active.get(event.pointerId ?? 0);
      if (press) owners.set(event, press);
    },
    capturedByOwner(id: number, target: Element | null) {
      const live = active.get(id)?.live;
      if (!live || live.content !== content || !live.owner || !target) return false;
      return target.closest(PRESS_TARGET) === live.owner.control;
    },
    finish(event: PointerEvent) {
      if (event.type !== "pointerup" && event.type !== "pointercancel") return false;
      const press = owners.get(event) ?? active.get(event.pointerId ?? 0);
      if (!press || active.get(press.id) !== press) return false;
      // A press ends wherever its pointer lifts, whatever seat's picture is over it.
      endPress(press, event, press.live ? press.live.origin.control : null);
      return true;
    },
    finishRejected(event: PointerEvent) {
      if (event.type !== "pointerup" && event.type !== "pointercancel") return false;
      const press = active.get(event.pointerId ?? 0);
      if (!press || press.live) return false;
      if (press.seatId === undefined || press.seatId !== content.parentElement?.dataset.playSurface) return false;
      // A queued terminal event of an already rejected press only retires its
      // entry; its control was told when the press was rejected.
      endPress(press, event, null);
      return true;
    },
    cancel(id: number, end?: PointerEvent) {
      const press = active.get(id);
      if (!end) {
        if (press?.live?.content !== content) return false;
        reject(press);
        return true;
      }
      if (!press) return false;
      const live = press.live;
      // A replayed rejected lift may only end a press of this seat; a newer
      // live press can own the same pointer ID and must be left alone.
      const owned = live
        ? live.content === content
        : press.seatId !== undefined && press.seatId === content.parentElement?.dataset.playSurface;
      if (!owned) return false;
      reject(press);
      if (active.get(id) === press) endPress(press, end, null);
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
