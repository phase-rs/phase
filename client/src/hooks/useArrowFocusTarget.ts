import { useEffect, useId, useSyncExternalStore } from "react";

import {
  arrowAttachedToFocus,
  type ArrowEndpoints,
  type ArrowFocusTarget,
} from "../components/targeting/arrowVisuals.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { useCanActForWaitingState } from "./usePlayerId.ts";

/** How long the pointer must hold still, or keyboard focus stay, before the
 *  arrows answer. */
export const ARROW_FOCUS_REST_MS = 200;
/** A card the pointer has left lets go after this long, however busily the pointer moves
 *  on. Longer than a rest, so going straight to another card does not let go in between. */
const LEAVE_MS = 2 * ARROW_FOCUS_REST_MS;
/** A resting hand still trembles; only travel beyond this counts as moving. */
const REST_SLOP_PX = 6;

/** Every object id the element's surface stands for. A collapsed pile or a
 *  grouped stack entry draws one representative but represents all its
 *  members, so hovering it must keep all of their arrows legible. */
function groupedIdsOf(element: Element): string[] | null {
  const raw = element.getAttribute("data-grouped-ids");
  if (raw == null) return null;
  const ids = raw.split(/\s+/).filter(Boolean);
  return ids.length > 0 ? ids : null;
}

function objectFocus(id: string, holder: Element): ArrowFocusTarget {
  const grouped = groupedIdsOf(holder);
  if (grouped == null || grouped.length === 1) return { kind: "object", id };
  return {
    kind: "object",
    id,
    ids: grouped.includes(id) ? grouped : [id, ...grouped],
  };
}

function sameFocus(previous: ArrowFocusTarget | null, next: ArrowFocusTarget | null): boolean {
  if (previous == null || next == null) return previous === next;
  if (previous.kind !== next.kind || previous.id !== next.id) return false;
  if (previous.kind !== "object" || next.kind !== "object") return true;
  const previousIds = previous.ids ?? [previous.id];
  const nextIds = next.ids ?? [next.id];
  return previousIds.length === nextIds.length
    && previousIds.every((id, index) => id === nextIds[index]);
}

/** Resolve the card, player HUD, stack entry or pile containing a node. Stack
 *  entries also carry `data-object-id`, so the order only matters for
 *  readability. */
function anchorOf(node: EventTarget | null): ArrowFocusTarget | null {
  if (!(node instanceof Element)) return null;
  const object = node.closest("[data-object-id]");
  if (object) {
    const id = object.getAttribute("data-object-id");
    return id == null ? null : objectFocus(id, object);
  }
  const hud = node.closest("[data-player-hud]");
  if (hud) {
    const id = hud.getAttribute("data-player-hud");
    return id == null ? null : { kind: "player", id };
  }
  // A pile/overflow tile has no representative object id of its own; the ids
  // it lists are the members it stands for.
  const grouped = node.closest("[data-grouped-ids]");
  if (grouped) {
    const ids = groupedIdsOf(grouped);
    if (ids != null) {
      return ids.length > 1
        ? { kind: "object", id: ids[0], ids }
        : { kind: "object", id: ids[0] };
    }
  }
  return null;
}

/** Where the mouse or the held finger is, where its rest began, and what its
 *  last event named there. */
interface PointerSpot {
  id: number;
  touch: boolean;
  x: number;
  y: number;
  restedFrom: { x: number; y: number };
  over: ArrowFocusTarget | null;
}

/** The arrows each mounted layer draws, by layer. */
const drawn = new Map<string, readonly ArrowEndpoints[]>();
const listeners = new Set<() => void>();
let spot: PointerSpot | null = null;
/** Where the last finger lifted. After it the browser can report a mouse over
 *  whatever the layout slid along: nobody's hover until a mouse moves. */
let liftedAt: { x: number; y: number } | null = null;
/** What the pointer, and separately keyboard focus, has rested on, and the game
 *  session that was in. */
let pointerTarget: ArrowFocusTarget | null = null;
let keyboardTarget: ArrowFocusTarget | null = null;
let restedSession = 0;
/** Layers on screen while the viewer is making a choice. */
let choosing = 0;
let pointerTimer: number | null = null;
let pointerFrame: number | null = null;
let leaveTimer: number | null = null;
let keyboardTimer: number | null = null;

const currentSession = () => useGameStore.getState().gameSessionGeneration;

function hasArrow(target: ArrowFocusTarget): boolean {
  for (const arrows of drawn.values()) {
    if (arrows.some((arrow) => arrowAttachedToFocus(target, arrow))) return true;
  }
  return false;
}

/** What has been rested on, or null when no drawn arrow belongs to it: a card
 *  without arrows says nothing about the others. The pointer goes first. */
function restedOnArrow(): ArrowFocusTarget | null {
  if (restedSession !== currentSession()) return null;
  if (pointerTarget && hasArrow(pointerTarget)) return pointerTarget;
  if (keyboardTarget && hasArrow(keyboardTarget)) return keyboardTarget;
  return null;
}

function emit(): void {
  for (const listener of listeners) listener();
}

/** Object ids start over in another game, so nothing rested on carries across. */
function enterSession(): void {
  if (restedSession === currentSession()) return;
  restedSession = currentSession();
  spot = null;
  pointerTarget = null;
  keyboardTarget = null;
}

function cancelPointerRest(): void {
  if (pointerTimer !== null) window.clearTimeout(pointerTimer);
  if (pointerFrame !== null) window.cancelAnimationFrame(pointerFrame);
  pointerTimer = null;
  pointerFrame = null;
}

function cancelLeaving(): void {
  if (leaveTimer !== null) window.clearTimeout(leaveTimer);
  leaveTimer = null;
}

/** Starts letting go when the pointer leaves the card it rested on, once. */
function noteLeaving(): void {
  if (!pointerTarget || sameFocus(pointerTarget, spot?.over ?? null)) {
    cancelLeaving();
    return;
  }
  leaveTimer ??= window.setTimeout(() => {
    leaveTimer = null;
    pointerTarget = null;
    emit();
  }, LEAVE_MS);
}

/** Leaving counts the same as arriving, so moving from one card to the next
 *  does not bring every arrow back in between. */
function startPointerRest(): void {
  cancelPointerRest();
  // An arrow born on a card the pointer has since left must not light it up.
  if (pointerTarget && !hasArrow(pointerTarget)) pointerTarget = null;
  noteLeaving();
  const session = currentSession();
  pointerTimer = window.setTimeout(() => {
    pointerTimer = null;
    // A busy page delivers pointer moves late, but always before the next
    // frame, so a rest counts only once that frame has come.
    pointerFrame = window.requestAnimationFrame(() => {
      pointerFrame = null;
      enterSession();
      if (session !== restedSession || choosing > 0) return;
      // Events can name a card that has gone, or that merely captured the
      // finger, so ask what is under the pointer now.
      const over = spot && anchorOf(document.elementFromPoint(spot.x, spot.y));
      if (spot && over && !sameFocus(spot.over, over)) {
        // The card came to the pointer, without an event: it gets a rest of its own.
        spot.over = over;
        startPointerRest();
        return;
      }
      pointerTarget = over;
      cancelLeaving();
      emit();
    });
  }, ARROW_FOCUS_REST_MS);
}

function near(from: { x: number; y: number }, event: PointerEvent): boolean {
  return Math.hypot(event.clientX - from.x, event.clientY - from.y) < REST_SLOP_PX;
}

function restAt(event: PointerEvent): void {
  enterSession();
  // A look at arrows begins when there are some.
  if (drawn.size === 0) return;
  const touch = event.pointerType === "touch";
  // The element a finger landed on goes on receiving its events wherever it slides.
  const over = anchorOf(touch ? document.elementFromPoint(event.clientX, event.clientY) : event.target);
  const at = { x: event.clientX, y: event.clientY };
  if (spot?.id === event.pointerId && near(spot.restedFrom, event) && sameFocus(spot.over, over)) {
    Object.assign(spot, at);
    return;
  }
  spot = { id: event.pointerId, touch, ...at, restedFrom: at, over };
  startPointerRest();
}

function onPointerDown(event: PointerEvent): void {
  // Nothing takes over from a finger that is resting.
  if (spot?.touch && spot.id !== event.pointerId) return;
  liftedAt = null;
  restAt(event);
}

function onPointerMove(event: PointerEvent): void {
  if (event.pointerType === "touch" || spot?.touch) {
    if (spot?.id === event.pointerId) restAt(event);
    return;
  }
  if (liftedAt && (event.type === "pointerover" || near(liftedAt, event))) return;
  liftedAt = null;
  restAt(event);
}

function endPointer(): void {
  spot = null;
  startPointerRest();
}

/** Only the window's edge is left without arriving anywhere else. */
function onPointerOut(event: PointerEvent): void {
  if (event.pointerType !== "touch" && !spot?.touch && event.relatedTarget === null) endPointer();
}

// Touch has no hover-out, so the finger's own lift ends its rest.
function onPointerUp(event: PointerEvent): void {
  if (event.pointerType !== "touch") return;
  liftedAt = { x: event.clientX, y: event.clientY };
  if (spot?.id !== event.pointerId) return;
  // A lifted finger is gone, not on its way to another card.
  cancelPointerRest();
  cancelLeaving();
  spot = null;
  pointerTarget = null;
  emit();
}

function onPointerCancel(event: PointerEvent): void {
  if (event.pointerType === "touch") onPointerUp(event);
  else if (!spot?.touch) endPointer();
}

function cancelKeyboardRest(): void {
  if (keyboardTimer !== null) window.clearTimeout(keyboardTimer);
  keyboardTimer = null;
}

function restKeyboard(next: ArrowFocusTarget | null): void {
  cancelKeyboardRest();
  if (drawn.size === 0) return;
  const session = currentSession();
  keyboardTimer = window.setTimeout(() => {
    keyboardTimer = null;
    enterSession();
    if (session !== restedSession || choosing > 0) return;
    keyboardTarget = next;
    emit();
  }, ARROW_FOCUS_REST_MS);
}

// A click or tap also focuses the control it lands on, and that focus stays
// behind. Only focus the player moved with the keyboard counts.
function onFocusIn(event: FocusEvent): void {
  const element = event.target;
  restKeyboard(element instanceof Element && element.matches(":focus-visible") ? anchorOf(element) : null);
}

function onFocusOut(): void {
  restKeyboard(null);
}

/** A pointer that picks cards ends its choice on one of them, or on its way to the button.
 *  Neither is a look at arrows, so nothing from before or during a choice counts after it. */
function forgetRests(): void {
  cancelPointerRest();
  cancelLeaving();
  cancelKeyboardRest();
  spot = null;
  pointerTarget = null;
  keyboardTarget = null;
}

function startChoosing(): () => void {
  choosing += 1;
  forgetRests();
  return () => {
    choosing -= 1;
    forgetRests();
  };
}

/** With the last arrow gone, the next combat's arrows start without a card singled out. */
function noteDrawn(layer: string, arrows: readonly ArrowEndpoints[]): void {
  if (arrows.length > 0) drawn.set(layer, arrows);
  else drawn.delete(layer);
  if (drawn.size === 0) forgetRests();
  emit();
}

const EVENTS: readonly (readonly [string, (event: never) => void])[] = [
  ["pointerdown", onPointerDown],
  ["pointermove", onPointerMove],
  ["pointerover", onPointerMove],
  ["pointerout", onPointerOut],
  ["pointerup", onPointerUp],
  ["pointercancel", onPointerCancel],
  ["focusin", onFocusIn],
  ["focusout", onFocusOut],
];

function subscribe(listener: () => void): () => void {
  if (listeners.size === 0) {
    for (const [type, handler] of EVENTS) document.addEventListener(type, handler as EventListener, true);
  }
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size > 0) return;
    for (const [type, handler] of EVENTS) document.removeEventListener(type, handler as EventListener, true);
    cancelPointerRest();
    cancelLeaving();
    cancelKeyboardRest();
    spot = null;
    liftedAt = null;
    pointerTarget = null;
    keyboardTarget = null;
  };
}

/**
 * The card, HUD or stack entry the player is examining, as a display-only
 * signal shared by every arrow layer. Arrows attached to it stay at full
 * strength; every other arrow steps back. A grouped surface reports every id it
 * represents, so hidden pile members keep their arrows lit.
 *
 * It answers only when the mouse, a held finger or keyboard focus has rested
 * for `ARROW_FOCUS_REST_MS` on something a drawn arrow belongs to, and never
 * while the viewer is making a choice: the pointer then travels over cards to
 * pick them, not to ask about their arrows. Does not read or write game
 * decisions, and listens in the capture phase so interactive cards that stop
 * propagation still report their hover.
 *
 * `arrows` are the ends of the arrows the calling layer has on screen. All layers share
 * one target, so resting on a blocker also steps the attack arrows back.
 */
export function useArrowFocusTarget(arrows: readonly ArrowEndpoints[]): ArrowFocusTarget | null {
  const layer = useId();
  const enabled = arrows.length > 0;
  const waitingType = useGameStore((s) => s.waitingFor?.type);
  const isChoosing = useCanActForWaitingState() && waitingType !== "Priority";
  // Listens before there are arrows too: the tap that declares an attack comes first, and
  // the browser may report a mouse over whatever lay under the button.
  const target = useSyncExternalStore(subscribe, restedOnArrow);

  // No cleanup between two lists: a layer that signed off for a moment would look like the
  // last arrow leaving.
  useEffect(() => noteDrawn(layer, arrows), [arrows, layer]);
  useEffect(() => () => noteDrawn(layer, []), [layer]);

  useEffect(() => (isChoosing ? startChoosing() : undefined), [isChoosing]);

  return enabled && !isChoosing ? target : null;
}
