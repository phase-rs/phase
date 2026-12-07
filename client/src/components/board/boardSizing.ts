const CARD_ASPECT_RATIO = 63 / 88; // ~0.716

/**
 * CR 712.4a: a meld pair's back faces are each half of one oversized card face.
 * Placed side by side, two cards make a card 1.4× the size of either, so a
 * melded permanent renders at this multiple of its row's card size.
 */
export const MELDED_CARD_SCALE = 1.4;

/** One contiguous render unit. Width/height include the paint outside the
 * unturned card and any fixed-width stagger, badges or divider. */
export interface RowFootprint {
  widthFactor: number;
  extraWidth: number;
  heightFactor: number;
  extraHeight: number;
}

/** Preserve order. For mixed heights, the fullest first line isn't always
 * the shortest packing: retain the least total height for each prefix. */
export function fitBattlefieldLines(
  items: readonly RowFootprint[], width: number, height: number,
  demand: number, floor: number, gap: number, rowGap: number,
) {
  const end = items.length;
  const used = new Float64Array(end + 1);
  const from = new Int32Array(end + 1);
  function fits(h: number) {
    used.fill(Infinity, 1);
    for (let i = 0; i < end; i++) {
      if (used[i] > height) continue;
      let w = 0, tallest = 0;
      for (let j = i; j < end; j++) {
        const item = items[j];
        w += item.widthFactor * h + item.extraWidth + (j === i ? 0 : gap);
        if (w > width) break;
        tallest = Math.max(tallest, item.heightFactor * h + item.extraHeight);
        const y = used[i] + (i ? rowGap : 0) + tallest;
        if (y > height) break;
        if (y < used[j + 1]) {
          used[j + 1] = y;
          from[j + 1] = i;
        }
      }
    }
    return used[end] <= height;
  }
  let h = demand;
  if (!fits(h)) {
    if (floor >= demand || !fits(floor)) return null;
    let hi = demand;
    h = floor;
    while (hi - h > .125) {
      const mid = (h + hi) / 2;
      if (fits(mid)) h = mid;
      else hi = mid;
    }
    fits(h);
  }
  const ends: number[] = [];
  for (let j = end; j > 0; j = from[j]) ends.push(j);
  return { height: h, paintedHeight: used[end], ends: ends.reverse() };
}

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
