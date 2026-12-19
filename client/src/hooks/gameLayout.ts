/**
 * The game page's layout, read in one place. The CSS lays the page out; this
 * module only measures what it laid out and hands the same numbers to every
 * reader, so two readers can never see two different boards. A reader
 * subscribes with `watchGameLayout`; one set of observers per board column
 * serves all of them.
 */

/** A box in viewport pixels. */
export interface LayoutBox {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

export interface GameLayout {
  viewportWidth: number;
  viewportHeight: number;
  /** The board column's layout box, without a screen shake's translate; null before it is laid out. */
  boardColumn: LayoutBox | null;
}

/** The horizontal offset a transform adds to the element (a screen shake), so
 *  a box measured from it follows the board's layout, not a frame of its shake. */
function translateX(element: HTMLElement): number {
  const transform = getComputedStyle(element).transform;
  if (!transform || transform === "none" || typeof DOMMatrixReadOnly === "undefined") return 0;
  return new DOMMatrixReadOnly(transform).m41;
}

/** The layout as it stands now, measured from the board column. */
export function measureGameLayout(board: HTMLElement): GameLayout {
  const viewport = { viewportWidth: window.innerWidth, viewportHeight: window.innerHeight };
  const box = board.getBoundingClientRect();
  if (!box.width) return { ...viewport, boardColumn: null };
  const shift = translateX(board);
  return {
    ...viewport,
    boardColumn: { left: box.left - shift, top: box.top, right: box.right - shift, bottom: box.bottom, width: box.width, height: box.height },
  };
}

const KEYS = ["left", "top", "right", "bottom", "width", "height"] as const;

function sameLayout(a: GameLayout, b: GameLayout): boolean {
  if (a.viewportWidth !== b.viewportWidth || a.viewportHeight !== b.viewportHeight) return false;
  if (!a.boardColumn || !b.boardColumn) return a.boardColumn === b.boardColumn;
  return KEYS.every((key) => a.boardColumn![key] === b.boardColumn![key]);
}

type Listener = (layout: GameLayout) => void;

interface Watch {
  layout: GameLayout;
  listeners: Set<Listener>;
  measure: () => void;
  detach: () => void;
}

const watches = new Map<HTMLElement, Watch>();

/**
 * Calls `listener` with the board's layout now, then again whenever it changes:
 * the column resizes (the game log docks or closes) or the window does. Returns
 * the unsubscribe; the observers go when the last reader of that board leaves.
 */
export function watchGameLayout(board: HTMLElement, listener: Listener): () => void {
  let watch = watches.get(board);
  if (!watch) {
    const created: Watch = { layout: measureGameLayout(board), listeners: new Set(), measure: () => {}, detach: () => {} };
    const measure = () => {
      const next = measureGameLayout(board);
      if (sameLayout(next, created.layout)) return;
      created.layout = next;
      // A reader may unsubscribe another while being told: one that has left is not told.
      for (const each of [...created.listeners]) if (created.listeners.has(each)) each(next);
    };
    created.measure = measure;
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(board);
    window.addEventListener("resize", measure);
    created.detach = () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
    };
    watches.set(board, created);
    watch = created;
  } else {
    // The column can move without resizing, which no observer reports: a new reader reads it fresh.
    watch.measure();
  }
  const current = watch;
  current.listeners.add(listener);
  listener(current.layout);
  return () => {
    current.listeners.delete(listener);
    if (current.listeners.size || watches.get(board) !== current) return;
    current.detach();
    watches.delete(board);
  };
}
