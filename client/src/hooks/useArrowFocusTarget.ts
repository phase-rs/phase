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

/** The arrows each mounted layer draws, by layer. */
const drawn = new Map<string, readonly ArrowEndpoints[]>();
const listeners = new Set<() => void>();
let pointerTarget: ArrowFocusTarget | null = null;
let keyboardTarget: ArrowFocusTarget | null = null;
/** What has been rested on for long enough. */
let rested: ArrowFocusTarget | null = null;
let restTimer: number | null = null;
let restFrame: number | null = null;
/** Where the pointer was when the running rest began. */
let restingAt = { x: 0, y: 0 };
/** After a touch the browser can report a mouse over whatever the layout slid
 *  under the lifted finger. That is nobody's hover until a mouse really moves. */
let mouseGone = false;

function emit(): void {
  for (const listener of listeners) listener();
}

function cancelRest(): void {
  if (restTimer !== null) window.clearTimeout(restTimer);
  if (restFrame !== null) window.cancelAnimationFrame(restFrame);
  restTimer = null;
  restFrame = null;
}

/** Leaving counts the same as arriving, so moving from one card to the next
 *  does not bring every arrow back in between. */
function targetChanged(): void {
  cancelRest();
  if (!sameFocus(rested, pointerTarget ?? keyboardTarget)) startRest();
}

function startRest(): void {
  cancelRest();
  restTimer = window.setTimeout(() => {
    restTimer = null;
    // A busy page delivers pointer moves late, but always before the next
    // frame, so a rest counts only once that frame has come.
    restFrame = window.requestAnimationFrame(() => {
      restFrame = null;
      rested = pointerTarget ?? keyboardTarget;
      emit();
    });
  }, ARROW_FOCUS_REST_MS);
}

function setPointer(next: ArrowFocusTarget | null): void {
  if (sameFocus(pointerTarget, next)) return;
  pointerTarget = next;
  targetChanged();
}

function setKeyboard(next: ArrowFocusTarget | null): void {
  if (sameFocus(keyboardTarget, next)) return;
  keyboardTarget = next;
  targetChanged();
}

function onPointerDown(event: PointerEvent): void {
  mouseGone = event.pointerType === "touch";
}

function onPointerMove(event: PointerEvent): void {
  if (mouseGone && event.pointerType !== "touch") {
    mouseGone = false;
    onPointerOver(event);
  }
  // Crossing a wide card slowly takes longer than a rest, so moving starts it over.
  if (restTimer === null && restFrame === null) return;
  if (Math.hypot(event.clientX - restingAt.x, event.clientY - restingAt.y) < REST_SLOP_PX) return;
  restingAt = { x: event.clientX, y: event.clientY };
  startRest();
}

function onPointerOver(event: PointerEvent): void {
  if (mouseGone && event.pointerType !== "touch") return;
  const next = anchorOf(event.target);
  if (next != null) setPointer(next);
}

function onPointerOut(event: PointerEvent): void {
  const leaving = anchorOf(event.target);
  if (leaving == null) return;
  // Moving between children of the same card is still that card's hover.
  if (sameFocus(leaving, anchorOf(event.relatedTarget))) return;
  setPointer(null);
}

// Touch has no hover-out, and the touched card may leave the board before the
// browser reports one, so the finger's own lift ends its rest.
function onPointerUp(event: PointerEvent): void {
  if (event.pointerType === "touch") setPointer(null);
}

function onPointerCancel(): void {
  setPointer(null);
}

// A click or tap also focuses the control it lands on, and that focus stays
// behind. Only focus the player moved with the keyboard counts.
function onFocusIn(event: FocusEvent): void {
  const element = event.target;
  setKeyboard(element instanceof Element && element.matches(":focus-visible") ? anchorOf(element) : null);
}

function onFocusOut(): void {
  setKeyboard(null);
}

function subscribe(listener: () => void): () => void {
  if (listeners.size === 0) {
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("pointermove", onPointerMove, true);
    document.addEventListener("pointerover", onPointerOver, true);
    document.addEventListener("pointerout", onPointerOut, true);
    document.addEventListener("pointerup", onPointerUp, true);
    document.addEventListener("pointercancel", onPointerCancel, true);
    document.addEventListener("focusin", onFocusIn, true);
    document.addEventListener("focusout", onFocusOut, true);
  }
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size > 0) return;
    document.removeEventListener("pointerdown", onPointerDown, true);
    document.removeEventListener("pointermove", onPointerMove, true);
    document.removeEventListener("pointerover", onPointerOver, true);
    document.removeEventListener("pointerout", onPointerOut, true);
    document.removeEventListener("pointerup", onPointerUp, true);
    document.removeEventListener("pointercancel", onPointerCancel, true);
    document.removeEventListener("focusin", onFocusIn, true);
    document.removeEventListener("focusout", onFocusOut, true);
    cancelRest();
    pointerTarget = null;
    keyboardTarget = null;
    rested = null;
    mouseGone = false;
  };
}

function subscribeToNothing(): () => void {
  return () => {};
}

/** The rested-on target, or null when no drawn arrow belongs to it: a card
 *  without arrows says nothing about the others. */
function restedOnArrow(): ArrowFocusTarget | null {
  for (const arrows of drawn.values()) {
    if (arrows.some((arrow) => arrowAttachedToFocus(rested, arrow))) return rested;
  }
  return null;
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
 * `arrows` are the ends of the arrows the calling layer draws. All layers share
 * one target, so resting on a blocker also steps the attack arrows back.
 */
export function useArrowFocusTarget(arrows: readonly ArrowEndpoints[]): ArrowFocusTarget | null {
  const layer = useId();
  const enabled = arrows.length > 0;
  const waitingType = useGameStore((s) => s.waitingFor?.type);
  const choosing = useCanActForWaitingState() && waitingType !== "Priority";
  const target = useSyncExternalStore(enabled ? subscribe : subscribeToNothing, restedOnArrow);

  useEffect(() => {
    if (arrows.length === 0) return undefined;
    drawn.set(layer, arrows);
    emit();
    return () => {
      drawn.delete(layer);
      emit();
    };
  }, [arrows, layer]);

  return enabled && !choosing ? target : null;
}
