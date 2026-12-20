const CARD_ASPECT_RATIO = 63 / 88; // ~0.716

/** BattlefieldRow's wrapped-face floor and spacing, in layout pixels. */
export const MINI_CARD_H = 44;
export const ART_CROP_AR = 4 / 3;
export const FULL_CARD_AR = 5 / 7;
export const ROW_GAP_PX = 8;
export const CREATURE_ROW_GAP_PX = 12;
/** Beside the rail a smaller face still owns a full touch target. */
export const RAIL_CARD_H = 24;
export const TOUCH_PX = 44;

export function railLineCapacity(width: number, aspect: number): number {
  return Math.max(0, 1 + Math.floor((width - RAIL_CARD_H * aspect) / TOUCH_PX));
}

export function inlineGroupCapacity(
  width: number,
  height: number,
  faceWidth: number,
  faceHeight: number,
  rowGap: number,
): number {
  // No budget yet (e.g. before layout): let the normal group threshold apply.
  if (!(faceWidth > 0 && faceHeight > 0)) return Infinity;
  const columns = Math.floor((Math.max(0, width) + ROW_GAP_PX) / (faceWidth + ROW_GAP_PX));
  const rows = Math.floor((Math.max(0, height) + rowGap) / (faceHeight + rowGap));
  return columns * rows;
}

/**
 * CR 712.4a: a meld pair's back faces are each half of one oversized card face.
 * Placed side by side, two cards make a card 1.4× the size of either, so a
 * melded permanent renders at this multiple of its row's card size.
 */
export const MELDED_CARD_SCALE = 1.4;

interface CardSizeOptions {
  baseWidth?: number;
  minWidth?: number;
  gap?: number;
}

interface CardSize {
  width: number;
  height: number;
  gap: number;
}

export function getCardSize(
  containerWidth: number,
  cardCount: number,
  options: CardSizeOptions = {},
): CardSize {
  const { baseWidth = 100, minWidth = 50, gap = 8 } = options;

  if (cardCount === 0) {
    return { width: baseWidth, height: baseWidth / CARD_ASPECT_RATIO, gap };
  }

  const scaleFactor = Math.min(
    1,
    containerWidth / (cardCount * (baseWidth + gap)),
  );
  const width = Math.max(minWidth, Math.round(baseWidth * scaleFactor));
  const height = Math.round(width / CARD_ASPECT_RATIO);

  return { width, height, gap: Math.round(gap * scaleFactor) };
}

/** Scale the shipped face after rounding, preserving its reference dimensions. */
export function getStackCardSize(stackCount: number, scale = 1): CardSize {
  const shrinkFactor = stackCount <= 1
    ? 1
    : Math.max(140 / 240, 1.2 / Math.sqrt(stackCount));
  const shippedWidth = stackCount <= 1 ? 240 : Math.round(240 * shrinkFactor);
  const shippedHeight = Math.round(shippedWidth / CARD_ASPECT_RATIO);
  return {
    width: Math.round(shippedWidth * scale),
    height: Math.round(shippedHeight * scale),
    gap: stackCount <= 1 ? 10 : 6,
  };
}
