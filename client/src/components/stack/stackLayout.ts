import { screenScale } from "../../utils/screenScale.ts";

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
// Past this the pill stops growing, so it never outweighs the card at large stack scales.
// The ceiling is a 1080p one: above it, it grows with the screen like the card does.
export const STACK_NAME_TAG_MAX_FONT_PX = 17;
const NAME_TAG_HEIGHT_RATIO = 1.6;
const NAME_TAG_PAD_X_RATIO = 7 / 18;
const NAME_TAG_MAX_WIDTH_BASE_PX = 80;
export const STACK_NAME_TAG_HIT_PX = 44;
const NAME_TAG_CLEARANCE_PX = 4;
// Where the printed title bar ends, as a share of the card's height (measured on real art at
// 156, 335 and 570px: 0.11 to 0.12; 0.125 keeps a few pixels of margin).
const TITLE_BAND_RATIO = 0.125;
// A 4px gutter below the hit box, like the ability rail's, so entrance motion
// and subpixel layout cannot make two adjacent boxes overlap (stackReview.spec
// requires non-overlapping 44px boxes that no other card covers).
const NAME_TAG_HIT_GUTTER_PX = 4;
// An ability's card is taller than its 144px step, so the card above overlaps
// its top 12px. When that card is raised it paints over those 12px, so a hit
// box under an ability row (an ability's own, or a spell's that follows one)
// starts below them.
const ABILITY_NAME_TAG_HIT_TOP_MIN_PX = 16;
// `main` starts an ability's target 26px down, which clears every overlap up to that.
const ABILITY_NAME_TAG_HIT_TOP_MAX_PX = 26;
// Three independent 44px controls with 4px gutters, beside ability text.
export const STACK_ABILITY_RAIL_WIDTH_PX = 48;
export const STACK_ABILITY_RAIL_HEIGHT_PX = 3 * STACK_ABILITY_RAIL_WIDTH_PX;

export function stackNameTagTopPx(cardHeight: number): number {
  // Under the title line: it starts 9px down and is 1.25 lines of the same text size.
  const underTitleText = 9 + Math.ceil(stackNameTitleFontPx(cardHeight) * 1.25) + 1;
  // The printed title bar grows with the card (its bottom edge is about 11% to 12% of the card's
  // height on a card with art), faster than the text size does. Never start the pill inside it:
  // the card's name is never covered.
  return Math.max(underTitleText, Math.ceil(cardHeight * TITLE_BAND_RATIO) + 1);
}

/** Card-title text size: always 1px larger than the player name's. */
export function stackNameTitleFontPx(cardHeight: number): number {
  return stackNameTagFontPx(cardHeight) + 1;
}

/** Drawn pill height: proportional to the card, never below 18px. */
export function stackNameTagPillHeightPx(cardHeight: number): number {
  return Math.max(STACK_NAME_TAG_MIN_HEIGHT_PX, Math.round(stackNameTagFontPx(cardHeight) * NAME_TAG_HEIGHT_RATIO));
}

/** Bold label size: proportional to the card like the printed title, 11px to 17px. */
export function stackNameTagFontPx(cardHeight: number): number {
  return Math.min(
    Math.round(STACK_NAME_TAG_MAX_FONT_PX * screenScale()),
    Math.max(STACK_NAME_TAG_MIN_FONT_PX, Math.round(cardHeight * NAME_TAG_FONT_RATIO)),
  );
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

/** Text of the smaller chips and corner badges on a card (targets, paid, Next, xN): one size
 *  below the name, never below the 10px they have always had, so they grow with the card too. */
export function stackChipFontPx(cardHeight: number): number {
  return Math.max(10, stackNameTagFontPx(cardHeight) - 1);
}

/** Where the printed cost's box starts on the card: 5% of its height down, less the 0.5% of
 *  its width backdrop (`ManaCostPips` FLUID_ANCHOR). */
function printedCostTopPx(cardWidth: number, cardHeight: number): number {
  return cardHeight * 0.05 - cardWidth * 0.005;
}

/** Line height of the top-right corner badge (Next, Casting): the 1.5 the page already gave it,
 *  or tighter (never below its text) on a small card, where the badge 8px above the card would
 *  otherwise reach the printed cost. The stack panel leaves only 10px above its first card on a
 *  phone, so the badge cannot rise further instead. */
export function stackCornerBadgeLineHeightPx(cardWidth: number, cardHeight: number): number {
  const font = stackChipFontPx(cardHeight);
  // 8px above the card, 2px padding top and bottom, ending 1px above the cost.
  const room = Math.floor(printedCostTopPx(cardWidth, cardHeight) - 1) + 8 - 4;
  return Math.max(font, Math.min(Math.round(font * 1.5), room));
}

/** Top of the top-right corner badge, relative to the card: 8px above it as on `main`; higher
 *  only if even the tightest line height would reach the printed cost. */
export function stackCornerBadgeTopPx(cardWidth: number, cardHeight: number): number {
  return Math.min(
    -8,
    Math.floor(printedCostTopPx(cardWidth, cardHeight) - 1) - (stackCornerBadgeLineHeightPx(cardWidth, cardHeight) + 4),
  );
}

/** The spell's targets chip: a little shorter than the name pill above it, never below 18px. */
export function stackTargetsChipHeightPx(cardHeight: number): number {
  return Math.max(STACK_NAME_TAG_MIN_HEIGHT_PX, stackNameTagPillHeightPx(cardHeight) - 2);
}

/** Transparent button height: 44px, or the pill when it is taller. */
export function stackNameTagHitHeightPx(cardHeight: number): number {
  return Math.max(STACK_NAME_TAG_HIT_PX, stackNameTagPillHeightPx(cardHeight));
}

/** Top of the hit box, which always contains the pill. A covered spell's
 *  box ends one gutter above the fan step, so the next card covers none of it;
 *  an ability's box starts below the card above's overlap. */
/** Where a hit box under an ability row starts: the real overlap (the card's height
 *  beyond the 144px step), at least 16px, at most the 26px `main` clears. Where that is
 *  below the pill's usual top, the pill moves down with it (`stackNameTagPillOffsetPx`). */
export function abilityOverlapHitTopPx(cardHeight: number): number {
  return Math.min(
    ABILITY_NAME_TAG_HIT_TOP_MAX_PX,
    Math.max(ABILITY_NAME_TAG_HIT_TOP_MIN_PX, cardHeight - STACK_ABILITY_RAIL_HEIGHT_PX),
  );
}

export function stackNameTagHitTopPx(cardHeight: number, isSpell: boolean, followsAbility = false): number {
  if (isSpell) {
    return stackFanStepPx(cardHeight, followsAbility) - NAME_TAG_HIT_GUTTER_PX - stackNameTagHitHeightPx(cardHeight);
  }
  return Math.max(
    abilityOverlapHitTopPx(cardHeight),
    stackNameTagTopPx(cardHeight) - (stackNameTagHitHeightPx(cardHeight) - stackNameTagPillHeightPx(cardHeight)),
  );
}

/** The pill's offset inside its hit box: at its usual top, or at the box's top when the box
 *  starts lower (under an ability card's overlap, which the box clears up to 26px), whichever
 *  is lower on the card. */
export function stackNameTagPillOffsetPx(cardHeight: number, isSpell: boolean, followsAbility = false): number {
  return Math.max(0, stackNameTagTopPx(cardHeight) - stackNameTagHitTopPx(cardHeight, isSpell, followsAbility));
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
  // overlap (the same start an ability's own target keeps), so its step grows
  // to hold the whole target plus the gutter.
  return followsAbility
    ? Math.max(step, abilityOverlapHitTopPx(cardHeight) + stackNameTagHitHeightPx(cardHeight) + NAME_TAG_HIT_GUTTER_PX)
    : step;
}
