// The tag hugs the title line above it: the title starts 9px down the card and
// is 1.25 lines of text, and the tag sits just under it, so the gap stays the
// same at every stack scale.
// The drawn pill scales with the card, like the printed title above it, whose
// text is a few percent of the card's height. The pill's text matches it (3.6%) and the
// pill is 1.6 times as tall, with floors of 18px and 11px so it stays
// readable on the smallest card (156px tall on narrow screens). The mock-up's
// 16px read too small. The 44px touch target is a transparent button around it.
export const STACK_NAME_TAG_MIN_HEIGHT_PX = 18;
export const STACK_NAME_TAG_MIN_FONT_PX = 11;
const NAME_TAG_FONT_RATIO = 0.036;
const NAME_TAG_HEIGHT_RATIO = 1.6;
const NAME_TAG_PAD_X_RATIO = 7 / 18;
const NAME_TAG_MAX_WIDTH_BASE_PX = 80;
export const STACK_NAME_TAG_HIT_PX = 44;
const NAME_TAG_CLEARANCE_PX = 4;
// A 4px gutter below the hit box, like the ability rail's, so entrance motion
// and subpixel layout cannot make two adjacent boxes overlap (stackReview.spec
// requires non-overlapping 44px boxes that no other card covers).
const NAME_TAG_HIT_GUTTER_PX = 4;
// An ability's card is taller than its 144px step, so the card above overlaps
// its top 12px. When that card is raised it paints over those 12px, so a hit
// box under an ability row (an ability's own, or a spell's that follows one)
// starts below them.
const ABILITY_NAME_TAG_HIT_TOP_MIN_PX = 16;
// Three independent 44px controls with 4px gutters, beside ability text.
export const STACK_ABILITY_RAIL_WIDTH_PX = 48;
export const STACK_ABILITY_RAIL_HEIGHT_PX = 3 * STACK_ABILITY_RAIL_WIDTH_PX;

export function stackNameTagTopPx(cardHeight: number): number {
  // Under the title line: it starts 9px down and is 1.25 lines of the same text size.
  return 9 + Math.ceil(stackNameTitleFontPx(cardHeight) * 1.25) + 1;
}

/** Card-title text size: always 1px larger than the player name's. */
export function stackNameTitleFontPx(cardHeight: number): number {
  return stackNameTagFontPx(cardHeight) + 1;
}

/** Drawn pill height: proportional to the card, never below 18px. */
export function stackNameTagPillHeightPx(cardHeight: number): number {
  return Math.max(STACK_NAME_TAG_MIN_HEIGHT_PX, Math.round(stackNameTagFontPx(cardHeight) * NAME_TAG_HEIGHT_RATIO));
}

/** Bold label size: proportional to the card like the printed title, never below 11px. */
export function stackNameTagFontPx(cardHeight: number): number {
  return Math.max(STACK_NAME_TAG_MIN_FONT_PX, Math.round(cardHeight * NAME_TAG_FONT_RATIO));
}

export function stackNameTagPadXPx(cardHeight: number): number {
  return Math.round(stackNameTagPillHeightPx(cardHeight) * NAME_TAG_PAD_X_RATIO);
}

/** Widest the pill may grow before the name truncates (also capped to the card). */
export function stackNameTagMaxWidthPx(cardHeight: number): number {
  return Math.round(
    (NAME_TAG_MAX_WIDTH_BASE_PX * stackNameTagPillHeightPx(cardHeight)) / STACK_NAME_TAG_MIN_HEIGHT_PX,
  );
}

/** Transparent button height: 44px, or the pill when it is taller. */
export function stackNameTagHitHeightPx(cardHeight: number): number {
  return Math.max(STACK_NAME_TAG_HIT_PX, stackNameTagPillHeightPx(cardHeight));
}

/** Top of the hit box, which always contains the pill. A covered spell's
 *  box ends one gutter above the fan step, so the next card covers none of it;
 *  an ability's box starts below the card above's overlap. */
export function stackNameTagHitTopPx(cardHeight: number, isSpell: boolean, followsAbility = false): number {
  if (isSpell) {
    return stackFanStepPx(cardHeight, followsAbility) - NAME_TAG_HIT_GUTTER_PX - stackNameTagHitHeightPx(cardHeight);
  }
  return Math.max(
    ABILITY_NAME_TAG_HIT_TOP_MIN_PX,
    stackNameTagTopPx(cardHeight) - (stackNameTagHitHeightPx(cardHeight) - stackNameTagPillHeightPx(cardHeight)),
  );
}

/** True when the row above `index` is an ability: its card is taller than its
 *  step, so when raised it covers the top of this row. */
export function followsAbilityRow(rows: ReadonlyArray<{ kind: { type: string } }>, index: number): boolean {
  return index > 0 && rows[index - 1]?.kind.type !== "Spell";
}

/** Leave the pill and its whole hit box exposed beneath each covered card,
 *  plus the gutter: 48px at the 18px pill, more as the stack scale grows. */
export function stackFanStepPx(cardHeight: number, followsAbility = false): number {
  const step = Math.ceil(Math.max(
    stackNameTagTopPx(cardHeight) + stackNameTagPillHeightPx(cardHeight) + NAME_TAG_CLEARANCE_PX,
    stackNameTagHitHeightPx(cardHeight) + NAME_TAG_HIT_GUTTER_PX,
  ));
  // A spell under an ability row starts its target below the ability card's
  // overlap (the same 16px an ability's own target keeps), so its step grows
  // to hold the whole target plus the gutter.
  return followsAbility
    ? Math.max(step, ABILITY_NAME_TAG_HIT_TOP_MIN_PX + stackNameTagHitHeightPx(cardHeight) + NAME_TAG_HIT_GUTTER_PX)
    : step;
}
