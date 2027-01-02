import type { ObjectId } from "../../adapter/types.ts";
import { screenScale } from "../../utils/screenScale.ts";
import { visibleRect, type PresentingBounds } from "../../utils/visibleRect.ts";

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
/** The pill's row is never wider than this share of its card. */
export const STACK_NAME_TAG_CARD_WIDTH_SHARE = 0.65;
export const STACK_NAME_TAG_HIT_PX = 44;
/** Side padding of the pills in a narrow covered copy's row, where X, name and Copy tag share about 100px. */
export const STACK_TIGHT_PAD_X_PX = 3;
/** On a card narrower than this, that row leaves no room for a readable piece of the name. */
export const STACK_TIGHT_NAME_MIN_CARD_WIDTH_PX = 130;
const NAME_TAG_CLEARANCE_PX = 4;
// Where the printed title bar ends, as a share of the card's height (measured on real art at
// 156, 335 and 570px: 0.11 to 0.12; 0.125 keeps a few pixels of margin).
const TITLE_BAND_RATIO = 0.125;
// A 4px gutter below the hit box, so entrance motion
// and subpixel layout cannot make two adjacent boxes overlap (stackReview.spec
// requires non-overlapping 44px boxes that no other card covers).
const NAME_TAG_HIT_GUTTER_PX = 4;
// The ability callout: a bubble off the panel's board side, beside the card it describes.
export const STACK_CALLOUT_GAP_PX = 10;
const CALLOUT_WIDTH_PER_FONT_PX = 20;
const CALLOUT_MIN_WIDTH_PX = 160;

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

/** The `max-width` inline value of the name tag's row: the pill's own cap and
 *  the card-width share, plus the row's clear-right calc when a bolt's touch
 *  target sits on that side. */
export function stackNameTagMaxWidthStyle(cardHeight: number, rowMaxWidth?: string): string {
  const cap = `${stackNameTagMaxWidthPx(cardHeight)}px`;
  const share = `${Math.round(STACK_NAME_TAG_CARD_WIDTH_SHARE * 100)}%`;
  return rowMaxWidth === undefined ? `min(${cap}, ${share})` : `min(${cap}, ${share}, ${rowMaxWidth})`;
}

/** The same cap in px, for a name in a row narrower than its card: a covered copy's. */
export function stackNameTagMaxWidthInRowPx(cardWidth: number, cardHeight: number): number {
  return Math.min(stackNameTagMaxWidthPx(cardHeight), Math.round(cardWidth * STACK_NAME_TAG_CARD_WIDTH_SHARE));
}

/** Text of the smaller chips and corner badges on a card (targets, paid, Next, xN): one size
 *  below the name, never below the 10px they have always had, so they grow with the card too. */
export function stackChipFontPx(cardHeight: number): number {
  return Math.max(10, stackNameTagFontPx(cardHeight) - 1);
}

/** How far above its card's bottom edge a top copy's spell column must end: the Copy badge's
 *  4px offset (`bottom-1`), its 4px vertical padding (`py-0.5`), its text line
 *  (`stackChipFontPx`), and a 2px gap. */
export function stackCopyBadgeColumnBottomPx(cardHeight: number): number {
  return 4 + stackChipFontPx(cardHeight) + 4 + 2;
}

/** Where the printed cost's box starts on the card: 5% of its height down, less the 0.5% of
 *  its width backdrop (`ManaCostPips` FLUID_ANCHOR). */
function printedCostTopPx(cardWidth: number, cardHeight: number): number {
  return cardHeight * 0.05 - cardWidth * 0.005;
}

/** Top of a covered copy's tag: under the printed cost, whose pips (6% of the card's width, plus
 *  the 1% their backdrop reaches down) grow with the card. */
export function stackCopyTagTopPx(cardWidth: number, cardHeight: number): number {
  return Math.max(24, Math.ceil(cardHeight * 0.05 + cardWidth * 0.07) + 2);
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
/** `-right-1` on the corner badge: 0.25rem (4px) past the card's right edge. */
export const STACK_CORNER_BADGE_RIGHT_REACH_PX = 4;

/** Geometry of the top-right corner badge (Casting, Next) relative to its card: the badge's
 *  top offset (negative: above the card), its type scale, and its box height (line height
 *  plus `py-0.5`'s 2px top and bottom padding). The rendered style and the held copy's
 *  fit both read this, so the tag can never drift outside the room reserved for it. */
export interface CornerBadgeGeometry {
  top: number;
  fontSize: number;
  lineHeight: number;
  height: number;
}

export function stackCornerBadgeGeometry(cardWidth: number, cardHeight: number): CornerBadgeGeometry {
  const lineHeight = stackCornerBadgeLineHeightPx(cardWidth, cardHeight);
  return {
    top: stackCornerBadgeTopPx(cardWidth, cardHeight),
    fontSize: stackChipFontPx(cardHeight),
    lineHeight,
    height: lineHeight + 4,
  };
}

/** Inline style of the top-right corner badge (line height as a px string, as the DOM
 *  has always carried it). */
export function stackCornerBadgeStyle(cardWidth: number, cardHeight: number): { top: number; fontSize: number; lineHeight: string } {
  const { top, fontSize, lineHeight } = stackCornerBadgeGeometry(cardWidth, cardHeight);
  return { top, fontSize, lineHeight: `${lineHeight}px` };
}

/** The spell's targets chip: a little shorter than the name pill above it, never below 18px. */
export function stackTargetsChipHeightPx(cardHeight: number): number {
  return Math.max(STACK_NAME_TAG_MIN_HEIGHT_PX, stackNameTagPillHeightPx(cardHeight) - 2);
}

/** Transparent button height: 44px, or the pill when it is taller. */
export function stackNameTagHitHeightPx(cardHeight: number): number {
  return Math.max(STACK_NAME_TAG_HIT_PX, stackNameTagPillHeightPx(cardHeight));
}

/** Top of the hit box, which always contains the pill. Every row, spell or ability, shows
 *  the same strip of its card when covered, so the box ends one gutter above the fan step
 *  and the next card covers none of it. */
export function stackNameTagHitTopPx(cardHeight: number): number {
  return stackFanStepPx(cardHeight) - NAME_TAG_HIT_GUTTER_PX - stackNameTagHitHeightPx(cardHeight);
}

/** The pill's offset inside its hit box, so the pill stays at its usual top. */
export function stackNameTagPillOffsetPx(cardHeight: number): number {
  return Math.max(0, stackNameTagTopPx(cardHeight) - stackNameTagHitTopPx(cardHeight));
}

/** Leave the pill and its whole hit box exposed beneath each covered card,
 *  plus the gutter: 48px at the 18px pill, more as the stack scale grows. The same
 *  step for abilities: their text is in the callout beside the panel, not on the card. */
export function stackFanStepPx(cardHeight: number): number {
  return Math.ceil(Math.max(
    stackNameTagTopPx(cardHeight) + stackNameTagPillHeightPx(cardHeight) + NAME_TAG_CLEARANCE_PX,
    stackNameTagHitHeightPx(cardHeight) + NAME_TAG_HIT_GUTTER_PX,
  ));
}

export const STACK_CALLOUT_TOGGLE_WIDTH_PX = 18;
export const STACK_CALLOUT_TOGGLE_HEIGHT_PX = 26;

/** An ability's bolt tab, relative to its card's top-left corner: it peeks 14px out of the
 *  card's board-side edge, centred on the name strip (below the Next badge on the top card). */
export function stackCalloutToggleBox(
  cardSize: { width: number; height: number },
  isTop: boolean,
  side: "left" | "right",
): { x: number; y: number; width: number; height: number } {
  const centred = stackFanStepPx(cardSize.height) / 2 - STACK_CALLOUT_TOGGLE_HEIGHT_PX / 2;
  const belowBadge = stackCornerBadgeTopPx(cardSize.width, cardSize.height)
    + stackCornerBadgeLineHeightPx(cardSize.width, cardSize.height) + 4 + 2;
  const inset = STACK_CALLOUT_TOGGLE_WIDTH_PX - 4;
  return {
    x: side === "left" ? -inset : cardSize.width + inset - STACK_CALLOUT_TOGGLE_WIDTH_PX,
    y: isTop ? Math.max(centred, belowBadge) : centred,
    width: STACK_CALLOUT_TOGGLE_WIDTH_PX,
    height: STACK_CALLOUT_TOGGLE_HEIGHT_PX,
  };
}

/** The smallest touch target a bolt gets where taps need room (44px, as the name tag's). */
export const STACK_CALLOUT_TOGGLE_HIT_PX = 44;
/** The name tag's left edge on a card where nothing moves it. */
export const STACK_NAME_TAG_LEFT_PX = 7;
/** Room between a bolt's touch target and the name tag beside it. */
const TOGGLE_HIT_GUTTER_PX = 2;

/** Screens where a bolt gets its full 44px touch target, and the controls beside it make room
 *  for it: touch screens up to an iPad's width. A mouse, or a wider screen, keeps the drawn tab
 *  as the bolt's target and everything where it was (Howard, 2026-12-07). */
export const STACK_TOGGLE_ROOM_QUERY = "(pointer: coarse) and (max-width: 1366px)";

/** A bolt's pressable box, relative to its card. Where `roomy` (`STACK_TOGGLE_ROOM_QUERY`) it is
 *  44x44, centred on the drawn tab (`stackCalloutToggleBox`) and reaching from the tab's outer
 *  edge into the card; the controls beside it keep clear of it (`stackNameTagLeftPx`,
 *  `stackToggleClearRightPx`, `stackSpellTargetsLeftPx`, `stackSpellTargetsRightInsetPx`).
 *  Elsewhere it is the drawn tab itself. */
export function stackCalloutToggleHitBox(
  cardSize: { width: number; height: number },
  isTop: boolean,
  side: "left" | "right",
  roomy: boolean,
): { x: number; y: number; width: number; height: number } {
  const tab = stackCalloutToggleBox(cardSize, isTop, side);
  if (!roomy) return tab;
  // On the left, 2px past the tab: to the pile's edge.
  const outer = side === "left" ? tab.x - 2 : tab.x + tab.width;
  return {
    x: side === "left" ? outer : outer - STACK_CALLOUT_TOGGLE_HIT_PX,
    y: tab.y + tab.height / 2 - STACK_CALLOUT_TOGGLE_HIT_PX / 2,
    width: STACK_CALLOUT_TOGGLE_HIT_PX,
    height: STACK_CALLOUT_TOGGLE_HIT_PX,
  };
}

/** How far the name tag's row keeps from its card's right edge: clear of the bolt's touch
 *  target on an ability's card when the bolt is on the right and needs room, else 7px. */
export function stackToggleClearRightPx(
  cardSize: { width: number; height: number },
  isTop: boolean,
  side: "left" | "right",
  roomy: boolean,
  hasToggle: boolean,
): number {
  if (!hasToggle || side !== "right" || !roomy) return STACK_NAME_TAG_LEFT_PX;
  return cardSize.width - stackCalloutToggleHitBox(cardSize, isTop, side, roomy).x + TOGGLE_HIT_GUTTER_PX;
}

/** How far a spell's targets button keeps from its card's right edge: where the bolt is on the
 *  right and needs room, clear of the touch target of the bolt on the card drawn just after it
 *  (which sits at least as far right), so a raised spell's button and that bolt each keep a
 *  44px box of their own. Elsewhere 0: the button may take the card's width. */
export function stackSpellTargetsRightInsetPx(
  cardSize: { width: number; height: number },
  side: "left" | "right",
  roomy: boolean,
): number {
  if (side !== "right" || !roomy) return 0;
  return cardSize.width - stackCalloutToggleHitBox(cardSize, false, side, roomy).x + TOGGLE_HIT_GUTTER_PX;
}

/** The widest step between cards in the pile, left to right (narrow screens and deep piles step less). */
export const STACK_STAGGER_X_PX = 10;

/** A spell's targets button's left edge. Where the bolt gets its full touch target on the
 *  board side (see `stackNameTagLeftPx`), the targets button moves in past the touch target of
 *  the bolt on the card drawn just after it (one stagger step further right), so a raised spell's
 *  button and that bolt each keep a 44px box of their own (Howard, 2026-12-07). Elsewhere it
 *  stays 7px in. */
export function stackSpellTargetsLeftPx(
  cardSize: { width: number; height: number },
  side: "left" | "right",
  roomy: boolean,
): number {
  if (side !== "left" || !roomy) return STACK_NAME_TAG_LEFT_PX;
  const hit = stackCalloutToggleHitBox(cardSize, false, side, roomy);
  return hit.x + hit.width + TOGGLE_HIT_GUTTER_PX + STACK_STAGGER_X_PX;
}

/** The name tag's left edge: beside the bolt's touch target on an ability's card when the
 *  bolt is on the left and needs room (see `stackCalloutToggleHitBox`), else 7px in. */
export function stackNameTagLeftPx(
  cardSize: { width: number; height: number },
  isTop: boolean,
  side: "left" | "right",
  roomy: boolean,
  hasToggle: boolean,
): number {
  if (!hasToggle || side !== "left" || !roomy) return STACK_NAME_TAG_LEFT_PX;
  const hit = stackCalloutToggleHitBox(cardSize, isTop, side, roomy);
  return hit.x + hit.width + TOGGLE_HIT_GUTTER_PX;
}

/** A clip path for a card raised over the cards drawn after it: everything but holes where
 *  their bolt tabs are, so a raised card never covers a tab (Howard, 2026-12-06). The holes
 *  are the tabs' own rounded shape; `boxes` are relative to the raised card. */
export function stackToggleHolesClipPath(
  boxes: { x: number; y: number; width: number; height: number }[],
  side: "left" | "right",
): string | undefined {
  if (boxes.length === 0) return undefined;
  // Far enough out for the card's badges, shadow and focus ring.
  const far = 10_000;
  const holes = boxes.map(({ x, y, width: w, height: h }) => {
    const r = Math.min(w, h) / 2;
    // The rounded end faces the board: left tabs round their left corners, right tabs their right.
    return side === "left"
      ? `M ${x + r} ${y} H ${x + w} V ${y + h} H ${x + r} A ${r} ${r} 0 0 1 ${x} ${y + h - r} V ${y + r} A ${r} ${r} 0 0 1 ${x + r} ${y} Z`
      : `M ${x} ${y} H ${x + w - r} A ${r} ${r} 0 0 1 ${x + w} ${y + r} V ${y + h - r} A ${r} ${r} 0 0 1 ${x + w - r} ${y + h} H ${x} Z`;
  });
  return `path(evenodd, "M ${-far} ${-far} H ${far} V ${far} H ${-far} Z ${holes.join(" ")}")`;
}

/** The callout's text size: one step above the card's chips, so it reads at arm's length. */
export function stackCalloutFontPx(cardHeight: number): number {
  return stackChipFontPx(cardHeight) + 1;
}

/** The callout's preferred width, which grows with its text. */
export function stackCalloutWidthPx(cardHeight: number): number {
  return Math.max(CALLOUT_MIN_WIDTH_PX, stackCalloutFontPx(cardHeight) * CALLOUT_WIDTH_PER_FONT_PX);
}

/** Narrowest the callout may be before it moves to the panel's other side. */
export const STACK_CALLOUT_MIN_WIDTH_PX = CALLOUT_MIN_WIDTH_PX;

/** Strict rectangle overlap check: touching edges do not count as covering. */
export function boundsOverlap(a: PresentingBounds, b: PresentingBounds): boolean {
  return a.right > a.left && a.bottom > a.top
    && b.right > b.left && b.bottom > b.top
    && a.left < b.right && a.right > b.left
    && a.top < b.bottom && a.bottom > b.top;
}

function permanentMatchesEligibleIds(el: Element, eligibleIds: ReadonlySet<ObjectId>): boolean {
  const rawId = el.getAttribute("data-permanent-card");
  if (rawId !== null && eligibleIds.has(Number(rawId))) return true;
  const grouped = el.getAttribute("data-grouped-ids");
  if (!grouped) return false;
  return grouped.split(/\s+/).some((token) => token !== "" && eligibleIds.has(Number(token)));
}

/** Whether any stack surface rect overlaps a visible eligible battlefield permanent
 *  (including grouped permanent piles). */
export function stackRectsCoverEligibleTarget(
  stackRects: readonly PresentingBounds[],
  eligibleIds: ReadonlySet<ObjectId>,
  scope: ParentNode,
  stackPanel?: Element | null,
): boolean {
  if (eligibleIds.size === 0 || stackRects.length === 0) return false;
  const usableStackRects = stackRects.filter((r) => r.right > r.left && r.bottom > r.top);
  if (usableStackRects.length === 0) return false;
  for (const el of scope.querySelectorAll("[data-permanent-card]")) {
    if (stackPanel?.contains(el)) continue;
    if (!permanentMatchesEligibleIds(el, eligibleIds)) continue;
    const cardRect = visibleRect(el);
    if (usableStackRects.some((stackRect) => boundsOverlap(stackRect, cardRect))) {
      return true;
    }
  }
  return false;
}
