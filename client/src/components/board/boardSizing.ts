const CARD_ASPECT_RATIO = 63 / 88; // ~0.716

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
