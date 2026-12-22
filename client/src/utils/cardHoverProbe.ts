/**
 * A control inside a `[data-card-hover]` element that is its own target, not the card (a stack
 * ability's bolt tab): the pointer on it does not keep the card's preview open.
 */
export const CARD_HOVER_EXEMPT_ATTRIBUTE = "data-card-hover-exempt";

/** Carried by the stack's bubble until its place and its entrance have come to rest. */
export const MOVING_CALLOUT_ATTRIBUTE = "data-stack-callout-moving";

/** Whether the stack's bubble is under the pointer and still moving: it may only be passing over the card. */
export function pointerOnMovingCallout(): boolean {
  return document.querySelector(`[${MOVING_CALLOUT_ATTRIBUTE}]:hover`) != null;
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
