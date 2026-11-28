/** How long every card must stay visible and still before it counts as landed. */
const STILL_MS = 100;
/** Longest wait; a card that never holds still is announced anyway. */
const LONGEST_WAIT_MS = 1600;
/** Movement below this between two frames counts as still. */
const STILL_PX = 0.5;

/** A shown card's box and opacity. */
interface Shown {
  box: DOMRect;
  opacity: number;
}

/** What shows of the card, or `null` while it is not on show at all. */
function shownCard(element: HTMLElement | null): Shown | null {
  if (!element) return null;
  const style = window.getComputedStyle(element);
  if (style.visibility === "hidden") return null;
  // A resting card may be translucent (tapped, phased out); only a card that
  // is invisible, or still fading, has not landed.
  const opacity = style.opacity === "" ? 1 : Number(style.opacity);
  if (!(opacity > 0.05)) return null;
  return { box: element.getBoundingClientRect(), opacity };
}

function same(first: Shown, second: Shown): boolean {
  const a = first.box;
  const b = second.box;
  return (
    Math.abs(first.opacity - second.opacity) < 0.005 &&
    Math.abs(a.left - b.left) < STILL_PX &&
    Math.abs(a.top - b.top) < STILL_PX &&
    Math.abs(a.width - b.width) < STILL_PX &&
    Math.abs(a.height - b.height) < STILL_PX
  );
}

/**
 * Calls `done` once the cards `find` returns have landed: all of them shown and
 * not moving. `find` is asked every frame, since a card can be redrawn on the
 * way. Returns a cancel function.
 */
export function whenCardsSettle(
  find: () => (HTMLElement | null)[],
  done: () => void,
): () => void {
  const startedAt = performance.now();
  let stillSince: number | null = null;
  let previous: (Shown | null)[] = [];
  let frame = 0;

  const step = () => {
    const now = performance.now();
    const cards = find().map(shownCard);
    const still =
      cards.length === previous.length &&
      cards.every((card, index) => {
        const before = previous[index];
        return card !== null && before !== null && before !== undefined && same(card, before);
      });
    previous = cards;
    stillSince = still ? (stillSince ?? now) : null;
    if (
      (stillSince !== null && now - stillSince >= STILL_MS) ||
      now - startedAt >= LONGEST_WAIT_MS
    ) {
      done();
      return;
    }
    frame = window.requestAnimationFrame(step);
  };

  frame = window.requestAnimationFrame(step);
  return () => window.cancelAnimationFrame(frame);
}
