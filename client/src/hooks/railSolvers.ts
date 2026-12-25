/**
 * Parts of a row that size their cards from their own box, in React state. The rail measure asks them to size for the
 * row with or without its room within one task, so it judges a row's cards at the size they will really have.
 */

/** Reads the part's box as it is now. The returned call sets the size that follows from it. */
export type RailSolver = (besideRail: boolean) => () => void;

interface Registered {
  solver: RailSolver;
  /** Sizing it another way can draw its cards anew (another line break, another layout). */
  redraws: boolean;
}

const solvers = new WeakMap<Element, Registered>();
const MARK = "data-rail-solver";

export function addRailSolver(element: Element, solver: RailSolver, { redraws = false } = {}): () => void {
  element.setAttribute(MARK, "");
  solvers.set(element, { solver, redraws });
  return () => {
    // One element can change hands (the creature row drawn another way), and the new solver registers first.
    if (solvers.get(element)?.solver !== solver) return;
    element.removeAttribute(MARK);
    solvers.delete(element);
  };
}

/** What is registered on a row's own element and inside it. */
function registeredIn(row: Element): Registered[] {
  return [row, ...row.querySelectorAll(`[${MARK}]`)].flatMap((element) => solvers.get(element) ?? []);
}

export const railSolversIn = (row: Element): RailSolver[] => registeredIn(row).map(({ solver }) => solver);

export const railRedraws = (row: Element): boolean => registeredIn(row).some(({ redraws }) => redraws);
