/** Where the viewer's plate and phase chips may go once a row has made room for the action rail. */

/** Space kept between the plate and a card when it has to sit between two. */
export const PLATE_GAP_PX = 2;
/** How far the plate may shrink to get there. */
export const PLATE_MIN_SCALE = 0.9;

export type Box = Pick<DOMRect, "left" | "right" | "top" | "bottom">;

export function resetPlateAdjustment(plate: HTMLElement) {
  plate.style.removeProperty("--rail-shift");
  plate.style.removeProperty("--rail-drop");
  plate.style.removeProperty("scale");
}

/** A move from where the parts sit now: `left` and `up` in the boxes' own pixels. */
export interface PlateSpot {
  left: number;
  up: number;
  scale: number;
}

const touches = (parts: Box[], obstacles: Box[]) => parts.some((part) => obstacles.some((box) =>
  box.left < part.right && box.right > part.left && box.top < part.bottom && box.bottom > part.top));

/** The nearest gap between the obstacles at the parts' height that holds them, shrinking a little if it must. */
function gap(parts: Box[], obstacles: Box[], areaLeft: number, areaRight?: number): PlateSpot | null {
  const left = Math.min(...parts.map((part) => part.left));
  const width = Math.max(...parts.map((part) => part.right)) - left;
  const centre = left + width / 2;
  const level = obstacles
    .filter((box) => (areaRight === undefined || box.left < areaRight) && parts.some((part) => box.top < part.bottom && box.bottom > part.top))
    .sort((a, b) => a.left - b.left);
  const spots: PlateSpot[] = [];
  let from = areaLeft;
  // In portrait the rail sits below the board, leaving the final gap available.
  if (areaRight !== undefined) level.push({ left: areaRight, right: areaRight, top: 0, bottom: 0 });
  for (const box of level) {
    const scale = Math.min(1, (box.left - from - 2 * PLATE_GAP_PX) / width);
    if (scale >= PLATE_MIN_SCALE) {
      const half = (width * scale) / 2 + PLATE_GAP_PX;
      spots.push({ left: centre - Math.min(Math.max(centre, from + half), box.left - half), up: 0, scale });
    }
    from = Math.max(from, box.right);
  }
  return spots.sort((a, b) => Math.abs(a.left) - Math.abs(b.left))[0] ?? null;
}

/**
 * Every spot is tried against the battlefield and the hand together: where the parts are, a gap at
 * that height, then the same two at each higher level where a part gets above a card, the smallest
 * lift first, never higher than the lift that clears the whole hand. Only where nothing is clear of
 * both does the battlefield alone decide (the plate then lies on the hand, as it does without the
 * rail's room). Null when no spot is clear of the battlefield either.
 */
export function choosePlateSpot(parts: Box[], cards: Box[], hand: Box[], areaLeft: number,
  portrait?: Pick<Box, "top" | "right">): PlateSpot | null {
  const here: PlateSpot = { left: 0, up: 0, scale: 1 };
  const clear = (from: Box[], obstacles: Box[]) => (touches(from, obstacles) ? gap(from, obstacles, areaLeft, portrait?.right) : here);
  const everything = [...cards, ...hand];
  const level = clear(parts, everything);
  if (level) return level;
  const top = Math.min(...parts.map((part) => part.top));
  const bottom = Math.max(...parts.map((part) => part.bottom));
  // The plate stays in its own band: it need never rise past the top of the hand, nor off the screen.
  const room = top - Math.max(0, portrait?.top ?? 0);
  const highest = portrait && !hand.length ? room : Math.min(room, bottom - Math.min(...hand.map((box) => box.top)));
  // What overlaps changes only as a part's bottom passes something's top, so these are all the levels.
  const lifts = [...new Set(parts.flatMap((part) => everything.map((box) => part.bottom - box.top)))]
    .filter((up) => up > 0 && up <= highest)
    .sort((a, b) => a - b);
  for (const up of lifts) {
    const lifted = clear(parts.map((part) => ({ left: part.left, right: part.right, top: part.top - up, bottom: part.bottom - up })), everything);
    if (lifted) return { ...lifted, up };
  }
  return clear(parts, cards);
}
