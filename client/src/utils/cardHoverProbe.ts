import type { ObjectId } from "../adapter/types.ts";

/**
 * Controls with this attribute never sustain a hover preview. By default they also
 * count as outside presses (stack bolt tabs). Use "hover-only" for controls whose
 * presses still belong to the card (battlefield markers).
 */
export const CARD_HOVER_EXEMPT_ATTRIBUTE = "data-card-hover-exempt";

/** Carried by the stack's bubble until its place and its entrance have come to rest. */
export const MOVING_CALLOUT_ATTRIBUTE = "data-stack-callout-moving";

/** Carried by the stack's bubble once the mouse on it has itself moved there, until it leaves. */
export const MOUSE_MOVED_ON_CALLOUT_ATTRIBUTE = "data-stack-callout-mouse-moved";

/** Carries the object id of a control whose keyboard focus, like the pointer on it, previews that object. */
export const FOCUS_INSPECT_ATTRIBUTE = "data-focus-inspects";

/** Whether the focused control is one that previews this object. */
export function focusInspects(objectId: number | null): boolean {
  return objectId != null && document.activeElement?.getAttribute(FOCUS_INSPECT_ATTRIBUTE) === String(objectId);
}

/** Whether the stack's bubble is sliding over a mouse that stays still: that has not left its card. */
export function calloutPassesStillMouse(): boolean {
  return document.querySelector(`[${MOVING_CALLOUT_ATTRIBUTE}]:not([${MOUSE_MOVED_ON_CALLOUT_ATTRIBUTE}]):hover`) != null;
}

/**
 * Whether the pointer is on this battlefield permanent, by the browser's `:hover`: its
 * markers and the attachments drawn inside it count, a marker's open list (drawn outside
 * the card) does not. No other card answers for the id.
 */
export function pointerOverPermanent(objectId: ObjectId): boolean {
  return document.querySelector(`[data-permanent-card="${objectId}"]:hover`) != null;
}

/** Whether the pointer is on a surface that keeps a hover preview open. */
export function pointerOverCardHover(): boolean {
  const card = document.querySelector("[data-card-hover]:hover");
  return card != null && card.querySelector(`[${CARD_HOVER_EXEMPT_ATTRIBUTE}]:hover`) == null;
}

/** A preview can cover the source card under a stationary mouse. */
export function elementInCardPreview(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest("[data-card-preview]") != null;
}

/** Whether the element belongs to the card's hover-preview surface. */
export function elementInCardHover(element: Element | null | undefined): boolean {
  return element?.closest("[data-card-hover]") != null && element.closest(`[${CARD_HOVER_EXEMPT_ATTRIBUTE}]`) == null;
}

/** Whether pressing the element counts as pressing the card for preview dismissal. */
export function elementInCardPress(element: Element | null): boolean {
  return element?.closest("[data-card-hover]") != null
    && element.closest(`[${CARD_HOVER_EXEMPT_ATTRIBUTE}]:not([${CARD_HOVER_EXEMPT_ATTRIBUTE}="hover-only"])`) == null;
}
