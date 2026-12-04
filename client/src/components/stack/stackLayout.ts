// The tag hugs the printed title (mock-up "Name line": 19px down a 156px card).
const NAME_TAG_MIN_TOP_PX = 19;
const NAME_TAG_TOP_RATIO = 0.12;
// The drawn pill (mock-up "Name line"). The 44px touch target is a transparent
// button around it.
export const STACK_NAME_TAG_HEIGHT_PX = 16;
export const STACK_NAME_TAG_HIT_PX = 44;
const NAME_TAG_CLEARANCE_PX = 4;
// A 4px gutter below the hit box, like the ability rail's, so entrance motion
// and subpixel layout cannot make two adjacent boxes overlap (stackReview.spec
// requires non-overlapping 44px boxes that no other card covers).
const NAME_TAG_HIT_GUTTER_PX = 4;
// An ability's card is taller than its 144px step, so the card above overlaps
// its top 12px. When that card is raised it paints over those 12px, so an
// ability's hit box starts below them.
const ABILITY_NAME_TAG_HIT_TOP_MIN_PX = 16;
// Three independent 44px controls with 4px gutters, beside ability text.
export const STACK_ABILITY_RAIL_WIDTH_PX = 48;
export const STACK_ABILITY_RAIL_HEIGHT_PX = 3 * STACK_ABILITY_RAIL_WIDTH_PX;

export function stackNameTagTopPx(cardHeight: number): number {
  return Math.max(NAME_TAG_MIN_TOP_PX, cardHeight * NAME_TAG_TOP_RATIO);
}

/** Top of the 44px hit box, which always contains the pill. A covered spell's
 *  box ends one gutter above the fan step, so the next card covers none of it;
 *  an ability's box starts below the card above's overlap. */
export function stackNameTagHitTopPx(cardHeight: number, isSpell: boolean): number {
  if (isSpell) return stackFanStepPx(cardHeight) - NAME_TAG_HIT_GUTTER_PX - STACK_NAME_TAG_HIT_PX;
  return Math.max(
    ABILITY_NAME_TAG_HIT_TOP_MIN_PX,
    stackNameTagTopPx(cardHeight) - (STACK_NAME_TAG_HIT_PX - STACK_NAME_TAG_HEIGHT_PX),
  );
}

/** Leave the pill and its whole 44px hit box exposed beneath each covered card.
 *  The mock-up's 38px is 10px short of hit box plus gutter, which is the least
 *  the browser cases allow. */
export function stackFanStepPx(cardHeight: number): number {
  return Math.ceil(Math.max(
    stackNameTagTopPx(cardHeight) + STACK_NAME_TAG_HEIGHT_PX + NAME_TAG_CLEARANCE_PX,
    STACK_NAME_TAG_HIT_PX + NAME_TAG_HIT_GUTTER_PX,
  ));
}
