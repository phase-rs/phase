import type { ObjectIncarnationRef } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { permanentOf } from "./permanentOf.ts";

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

/**
 * Names a control by what stays the same when its card is built anew: which object it is, which stay on the battlefield, which
 * group, and which control of that card. `undefined` when the card does not say all of that.
 */
export function rebuiltControlKey(control: Element): string | undefined {
  const { object, id, incarnation, group, occurrences } = pressIdentity(control);
  if (!object || id === undefined || incarnation === undefined || (group !== undefined && occurrences === undefined)) return undefined;
  const isCard = control === object;
  return JSON.stringify([
    id, incarnation, group, occurrences, isCard, control.tagName, control.getAttribute("role"),
    isCard ? null : control.getAttribute("aria-label") ?? control.textContent,
  ]);
}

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
  carryDecision(after: string | null): boolean;
  /** The decision this authority stands on. */
  decision(): string | null;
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
    carryDecision(after: string | null): boolean {
      // A press that began on no decision keeps today's rewind/prompt/viewer
      // checks; only the decision moves, and only onto a present one.
      if (decision === null || after === null) return false;
      decision = after;
      return true;
    },
    decision: () => decision,
  });
}

/** The authorities of the still pictures that are up, each with the board an own touch last carried it to. */
const pictureAuthorities = new Map<SeatAuthority, number | null>();

/** Lets a still picture continue on the decision the player's own touch opens. Returns the end of it. */
export function trackPictureAuthority(authority: SeatAuthority): () => void {
  pictureAuthorities.set(authority, null);
  return () => {
    pictureAuthorities.delete(authority);
  };
}

/** The decision and board a touch is sent on. */
export interface TouchOrigin {
  decision: string | null;
  revision: number | undefined;
}

/** The boards the player's last applied touch led from and to, and the game session they are of. */
let lastOwnTouch: { game: number; from: number; to: number | null } | null = null;

export function touchOrigin(): TouchOrigin {
  const game = useGameStore.getState();
  return { decision: decisionIdentity(game), revision: game.gameState?.derived?.state_revision };
}

/** The board that the present one came from by this player's touch of `target`, if it did. */
function ownTouchFrom(target: ObjectIncarnationRef): number | null {
  const receipt = useGameStore.getState().gameState?.derived?.own_touch;
  return typeof receipt?.from_revision === "number"
    && receipt.target?.object_id === target.object_id
    && receipt.target?.incarnation === target.incarnation ? receipt.from_revision : null;
}

/**
 * Continue the still pictures that are up after a touch of `target` sent on `origin` was
 * applied. The player goes on pressing the same picture, whose decision only their own touch
 * has changed: the receipt proves it, as it does for a live press in `carryOwnTouch`. Of two
 * touches sent on one board, the second is applied to the board the first one made.
 */
export function carryPictures(target: ObjectIncarnationRef, origin: TouchOrigin): void {
  const from = ownTouchFrom(target);
  if (from === null) return;
  const game = useGameStore.getState();
  const revision = game.gameState?.derived?.state_revision ?? null;
  for (const [picture, carriedTo] of pictureAuthorities) {
    const isOnThatBoard = from === carriedTo || (from === origin.revision && picture.decision() === origin.decision);
    if (isOnThatBoard && picture.carryDecision(decisionIdentity(game))) pictureAuthorities.set(picture, revision);
  }
  lastOwnTouch = { game: game.gameSessionGeneration, from, to: revision };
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
  /** The board revision this press began on, for matching its own touch receipt. */
  revision: number | undefined;
  /** A press carries once. A second touch's receipt starts from a later revision and is refused by that alone; this states the
   *  rule directly instead of leaving it to follow from how revisions move. */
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

const replayedFrom = new WeakMap<Event, { original: Event; madeAt: number }>();

/** Marks an event a seat replays from its still picture: it says what `original` did at `madeAt` (`performance.now()`), not now. */
export function markSeatReplay(event: Event, original: Event, madeAt = performance.now()): void {
  replayedFrom.set(event, { original, madeAt });
}

/** The event on a seat's still picture that this one replays, if it is a replay. */
export function seatReplayOf(event: Event): Event | undefined {
  return replayedFrom.get(event)?.original;
}

/** When a seat's picture handled this event, on the clock of `performance.now()`, or now for a live event. A seat can deliver one late. */
export function madeAt(event: Event): number {
  return replayedFrom.get(event)?.madeAt ?? performance.now();
}

const pictured = new WeakMap<Element, { readonly live: Element; readonly data: ReadonlyMap<string, string> }>();

/**
 * Records the data attributes of the live element that `copy` pictures, as they are now. The
 * picture shows what the seat was; what the live elements become under it changes nothing.
 */
export function markPictured(copy: Element, live: Element): void {
  const data = new Map<string, string>();
  for (const { name, value } of Array.from(live.attributes)) if (name.startsWith("data-")) data.set(name, value);
  pictured.set(copy, { live, data });
}

/** The data attributes of the live element that an element of a seat's still picture shows. */
export function picturedData(copy: Element): ReadonlyMap<string, string> | undefined {
  return pictured.get(copy)?.data;
}

/** An element of a still picture, and the live one it was taken of, which may be gone by now. */
export interface PicturedElement {
  readonly copy: Element;
  readonly live: Element;
}

/** A seat behind its still picture, for as long as the picture is up: a press on it already
 *  gives the seat back its own layout, some time before the picture goes. */
export interface CoveredSeat {
  readonly picture: Element;
  /** What the picture was taken of. */
  readonly content: Element;
}

export function coveredSeats(): CoveredSeat[] {
  return Array.from(document.querySelectorAll("[data-seat-hold]")).flatMap((picture) => {
    const content = picture.firstElementChild && pictured.get(picture.firstElementChild)?.live;
    return content ? [{ picture, content }] : [];
  });
}

export function seatCoverFor(element: Element, covered: readonly CoveredSeat[]): CoveredSeat | undefined {
  return covered.find(({ content }) => content.contains(element));
}

function standInFor(copy: Element, data: ReadonlyMap<string, string>): Element {
  const standIn = document.createElement(copy.localName);
  for (const [name, value] of data) standIn.setAttribute(name, value);
  return standIn;
}

/** For each picture, one stand-in per element it shows, with the data attributes that one had. */
const indexes = new WeakMap<Element, { readonly all: Element; readonly shown: ReadonlyMap<Element, PicturedElement> }>();

/** What `selector` named in a covered seat when its picture was taken. The selector may ask
 *  for a tag and data attributes of one element. */
export function findPictured({ picture }: CoveredSeat, selector: string): PicturedElement[] {
  // A picture never changes, so it is gone through once.
  let index = indexes.get(picture);
  if (!index) {
    const all = document.createElement("div");
    const shown = new Map<Element, PicturedElement>();
    for (const copy of Array.from(picture.querySelectorAll("*"))) {
      const original = pictured.get(copy);
      if (!original || original.data.size === 0) continue;
      const standIn = all.appendChild(standInFor(copy, original.data));
      shown.set(standIn, { copy, live: original.live });
    }
    index = { all, shown };
    indexes.set(picture, index);
  }
  const { all, shown } = index;
  return Array.from(all.querySelectorAll(selector), (standIn) => shown.get(standIn)!);
}

/** The live and pictured elements that a selector names on screen. */
export function shownSurfaces(selector: string, covered: readonly CoveredSeat[]) {
  const live = Array.from(document.querySelectorAll(selector));
  const showing = live.filter((element) => !seatCoverFor(element, covered))
    .map((element) => ({ element, shown: element }));
  for (const seat of covered) {
    for (const { copy, live: element } of findPictured(seat, selector)) showing.push({ element, shown: copy });
  }
  return { showing, arriving: showing.length === 0 && live.length > 0 };
}

const standIns = new WeakMap<Element, Element>();

function matchesPictured(element: Element, selector: string): boolean {
  const data = picturedData(element);
  if (!data) return element.matches(selector);
  let standIn = standIns.get(element);
  if (!standIn) standIns.set(element, standIn = standInFor(element, data));
  return standIn.matches(selector);
}

/** `Element.closest` for an element of a still picture, by what it shows. The live page
 *  around the picture counts too. */
export function closestPictured(element: Element, selector: string): Element | null {
  for (let node: Element | null = element; node; node = node.parentElement) if (matchesPictured(node, selector)) return node;
  return null;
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
 * Continue the live press of `pointerId` after its own touch of `target` was
 * applied, at most once per press. The touch dispatch calls this only on an
 * applied outcome. The published receipt itself proves the exact board, so no
 * store subscription or transition comparison is needed. The press carries
 * only when all of these hold:
 * - the pointer still owns a live press that no receipt has carried yet;
 * - the pressed control's permanent (`permanentOf`) is `target` (same
 *   id and incarnation), so a hover's touch arriving after a press on another
 *   card cannot carry that press;
 * - the press stored a numeric board revision at pointerdown (a missing
 *   revision from an older server never matches);
 * - the present board's `derived.own_touch` names the same target and its
 *   `from_revision` equals the revision the press stored, proving the receipt
 *   belongs to this player's press and board;
 * - both the press's starting decision and the present decision identity are
 *   present.
 * The press's decision then becomes the present decision identity, so its lift
 * and click land on the decision the touch opened.
 */
export function carryOwnTouch(pointerId: number, target: ObjectIncarnationRef): void {
  const live = active.get(pointerId)?.live;
  if (!live || live.ownTouchCarried) return;
  const card = permanentOf(live.origin.control);
  if (!card
    || card.dataset.permanentCard !== String(target.object_id)
    || card.dataset.objectIncarnation !== String(target.incarnation)) return;
  const from = ownTouchFrom(target);
  if (typeof live.revision !== "number" || from === null) return;
  // The player's touch of another card may have been applied in between, and changed the board first.
  const viaOther = lastOwnTouch?.game === useGameStore.getState().gameSessionGeneration && lastOwnTouch.to === from && lastOwnTouch.from === live.revision;
  if (from !== live.revision && !viaOther) return;
  if (live.current.carryDecision(decisionIdentity(useGameStore.getState()))) live.ownTouchCarried = true;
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
    const initial = useGameStore.getState();
    active.set(id, {
      id, seatId: seat.dataset.playSurface, destination: destinationOf(control), released: false,
      live: {
        content, origin: pressIdentity(control), current: seatAuthority(content, seat), capture: null, owner: null,
        path: pressPath(target), pointerType: event.pointerType, isPrimary: event.isPrimary, button: event.button,
        revision: initial.gameState?.derived?.state_revision,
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
