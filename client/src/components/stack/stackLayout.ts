// The tag hugs the printed title (mock-up "Name line": 19px down a 156px card).
const NAME_TAG_MIN_TOP_PX = 19;
const NAME_TAG_TOP_RATIO = 0.12;
// The drawn pill (mock-up "Name line"). The 44px touch target is a transparent
// button around it and does not reserve fan space.
export const STACK_NAME_TAG_HEIGHT_PX = 16;
export const STACK_NAME_TAG_HIT_PX = 44;
const NAME_TAG_CLEARANCE_PX = 3;
// Three independent 44px controls with 4px gutters, beside ability text.
export const STACK_ABILITY_RAIL_WIDTH_PX = 48;
export const STACK_ABILITY_RAIL_HEIGHT_PX = 3 * STACK_ABILITY_RAIL_WIDTH_PX;

export function stackNameTagTopPx(cardHeight: number): number {
  return Math.max(NAME_TAG_MIN_TOP_PX, cardHeight * NAME_TAG_TOP_RATIO);
}

/** Top of the 44px hit area. It ends at the fan step, so it never reaches the
 *  next card or the description panel that starts there. */
export function stackNameTagHitTopPx(cardHeight: number): number {
  return stackFanStepPx(cardHeight) - STACK_NAME_TAG_HIT_PX;
}

/** Leave the whole visible name pill exposed beneath each covered card. */
export function stackFanStepPx(cardHeight: number): number {
  return Math.ceil(stackNameTagTopPx(cardHeight) + STACK_NAME_TAG_HEIGHT_PX + NAME_TAG_CLEARANCE_PX);
}
