/** How long every card must stay visible and still before it counts as landed. */
const STILL_MS = 100;
/** Longest wait; a card that never holds still is announced anyway. */
const LONGEST_WAIT_MS = 1600;
/** Movement below this between two frames counts as still. */
const STILL_PX = 0.5;

/** The card's box if it is fully shown, else `null`. */
function shownBox(element: HTMLElement | null): DOMRect | null {
  if (!element) return null;
  const style = window.getComputedStyle(element);
  if (style.visibility === "hidden") return null;
  if (style.opacity !== "" && Number(style.opacity) < 0.99) return null;
  return element.getBoundingClientRect();
}

function same(a: DOMRect, b: DOMRect): boolean {
  return (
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
  let previous: (DOMRect | null)[] = [];
  let frame = 0;

  const step = () => {
    const now = performance.now();
    const boxes = find().map(shownBox);
    const still =
      boxes.length === previous.length &&
      boxes.every((box, index) => {
        const before = previous[index];
        return box !== null && before !== null && before !== undefined && same(box, before);
      });
    previous = boxes;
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
