/**
 * The permanent `element` belongs to. Pile, collapse, and row-total counts belong
 * to their slot's anchored face, though the badge renders beside it; a fan count
 * is not part of any face.
 */
export function permanentOf(element: Element | null | undefined): HTMLElement | null {
  const count = element?.closest("[data-permanent-count]");
  return (count
    ? count.closest(".permanent-count-slot")?.querySelector<HTMLElement>('[data-permanent-card][data-permanent-count-anchor]:not([data-permanent-count-anchor="fan"])')
    : element?.closest<HTMLElement>("[data-permanent-card]")) ?? null;
}
