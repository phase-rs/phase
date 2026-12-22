/**
 * A control inside a `[data-card-hover]` element that is its own target, not the card (a stack
 * ability's bolt tab): the pointer on it does not keep the card's preview open.
 */
export const CARD_HOVER_EXEMPT_ATTRIBUTE = "data-card-hover-exempt";

/** Carried by the stack's bubble until its place and its entrance have come to rest. */
export const MOVING_CALLOUT_ATTRIBUTE = "data-stack-callout-moving";

/**
 * Whether the pointer is over an inspectable card (or its info panel), by the browser's own
 * `:hover` hit-test, and not on a control inside it marked `data-card-hover-exempt`. The stack's
 * bubble sliding over a still mouse keeps the preview it covers until the bubble comes to rest.
 */
export function pointerOverCardHover(): boolean {
  if (document.querySelector(`[${MOVING_CALLOUT_ATTRIBUTE}]:hover`)) return true;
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
