/**
 * A control inside a `[data-card-hover]` element that is its own target, not the card (a stack
 * ability's bolt tab): the pointer on it does not keep the card's preview open.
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
 * Whether the pointer is over an inspectable card (or its info panel), by the browser's own
 * `:hover` hit-test, and not on a control inside it marked `data-card-hover-exempt`.
 */
export function pointerOverCardHover(): boolean {
  const card = document.querySelector("[data-card-hover]:hover");
  return card != null && card.querySelector(`[${CARD_HOVER_EXEMPT_ATTRIBUTE}]:hover`) == null;
}

/** A preview can cover the source card under a stationary mouse. */
export function elementInCardPreview(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest("[data-card-preview]") != null;
}

/** Whether an element is part of an inspectable card, not a control of its own inside one. */
export function elementInCardHover(element: Element | null | undefined): boolean {
  return element?.closest("[data-card-hover]") != null && element.closest(`[${CARD_HOVER_EXEMPT_ATTRIBUTE}]`) == null;
}
