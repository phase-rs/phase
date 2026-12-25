/**
 * Parts of a row that size their cards from their own box, in React state. The rail measure asks them to size for the
 * row with or without its room within one task, so it judges a row's cards at the size they will really have.
 */

/** Reads the part's box as it is now. The returned call sets the size that follows from it. */
export type RailSolver = (besideRail: boolean) => () => void;

const solvers = new WeakMap<Element, RailSolver>();
const MARK = "data-rail-solver";

export function addRailSolver(element: Element, solver: RailSolver): () => void {
  element.setAttribute(MARK, "");
  solvers.set(element, solver);
  return () => {
    // One element can change hands (the creature row drawn another way), and the new solver registers first.
    if (solvers.get(element) !== solver) return;
    element.removeAttribute(MARK);
    solvers.delete(element);
  };
}

/** The solvers of a row: its own element's and those inside it. */
export function railSolversIn(row: Element): RailSolver[] {
  return [row, ...row.querySelectorAll(`[${MARK}]`)].flatMap((element) => solvers.get(element) ?? []);
}
