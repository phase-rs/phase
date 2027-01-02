export interface FxOptions {
  /** Pieces for the stylesheet to place: how many, or how many of each class. */
  pieces?: number | Record<string, number>;
  /** How hard a blow lands, for the stylesheet to draw it by. */
  weight?: string;
  text?: string;
  /** Inline custom properties, e.g. `--x`. */
  vars?: Record<string, string | number>;
  /** How long the element lives. */
  lifeMs: number;
  /** An element of the same kind already showing gives way to this one. */
  replace?: boolean;
}

/**
 * An even-looking scatter from 0 to 1. The same piece always lands in the same
 * place. The two steps used below fill a plane evenly together; two that
 * nearly add up to 1 would string the pieces out along a line.
 */
const scatter = (i: number, step: number) => String((i * step) % 1);

/**
 * Adds one short-lived, inert effect element. Effects are plain DOM rather than
 * React state: a busy combat step spawns dozens, and none of them is app state.
 */
export function spawnFx(layer: HTMLElement, kind: string, options: FxOptions): HTMLElement {
  if (options.replace) layer.querySelectorAll(`.fx-${kind}`).forEach((node) => node.remove());
  const node = document.createElement("div");
  node.className = `fx fx-${kind}`;
  for (const [name, value] of Object.entries(options.vars ?? {})) node.style.setProperty(name, String(value));
  if (options.weight) node.dataset.weight = options.weight;
  const pieces = typeof options.pieces === "number" ? { "": options.pieces } : options.pieces ?? {};
  for (const [name, count] of Object.entries(pieces)) {
    for (let i = 0; i < count; i++) {
      const piece = document.createElement("i");
      piece.className = name;
      piece.style.setProperty("--i", String(i));
      piece.style.setProperty("--r", scatter(i + 1, 0.618));
      piece.style.setProperty("--q", scatter(i + 1, 0.443));
      node.append(piece);
    }
  }
  if (options.text !== undefined) {
    const label = document.createElement("b");
    label.textContent = options.text;
    node.append(label);
  }
  layer.append(node);
  setTimeout(() => node.remove(), options.lifeMs);
  return node;
}
