// Keep the controller tag below the printed title and mana pips.
const NAME_TAG_MIN_TOP_PX = 26;
const NAME_TAG_TOP_RATIO = 0.105;
export const STACK_NAME_TAG_HEIGHT_PX = 44;
const NAME_TAG_CLEARANCE_PX = 2;
// Three independent 44px controls with 4px gutters, beside ability text.
export const STACK_ABILITY_RAIL_WIDTH_PX = 48;
export const STACK_ABILITY_RAIL_HEIGHT_PX = 3 * STACK_ABILITY_RAIL_WIDTH_PX;

export function stackNameTagTopPx(cardHeight: number): number {
  return Math.max(NAME_TAG_MIN_TOP_PX, cardHeight * NAME_TAG_TOP_RATIO);
}

/** Leave the whole controller line exposed beneath each covered card. */
export function stackFanStepPx(cardHeight: number): number {
  return Math.ceil(stackNameTagTopPx(cardHeight) + STACK_NAME_TAG_HEIGHT_PX + NAME_TAG_CLEARANCE_PX);
}
