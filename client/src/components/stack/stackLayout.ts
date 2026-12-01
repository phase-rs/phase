// Keep the controller tag below the printed title and mana pips.
const NAME_TAG_MIN_TOP_PX = 26;
const NAME_TAG_TOP_RATIO = 0.105;
export const STACK_NAME_TAG_HEIGHT_PX = 16;
const NAME_TAG_CLEARANCE_PX = 2;

export function stackNameTagTopPx(cardHeight: number): number {
  return Math.max(NAME_TAG_MIN_TOP_PX, cardHeight * NAME_TAG_TOP_RATIO);
}

/** Leave the whole controller line exposed beneath each covered card. */
export function stackFanStepPx(cardHeight: number): number {
  return Math.ceil(stackNameTagTopPx(cardHeight) + STACK_NAME_TAG_HEIGHT_PX + NAME_TAG_CLEARANCE_PX);
}
