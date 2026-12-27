/** Reads a data attribute of an element: on the board from the element itself. */
export type ReadData = (element: Element, name: string) => string | null | undefined;

const onBoard: ReadData = (element, name) => element.getAttribute(name);

function closestWith(element: Element | null | undefined, name: string, read: ReadData): HTMLElement | null {
  for (let node = element; node; node = node.parentElement) if (read(node, name) != null) return node as HTMLElement;
  return null;
}

/**
 * The permanent `element` belongs to. Pile, collapse, and row-total counts belong
 * to their slot's anchored face, though the badge renders beside it; a fan count
 * is not part of any face. In a seat's still picture, `read` says what the elements show.
 */
export function permanentOf(element: Element | null | undefined, read: ReadData = onBoard): HTMLElement | null {
  const count = closestWith(element, "data-permanent-count", read);
  if (!count) return closestWith(element, "data-permanent-card", read);
  const slot = count.closest(".permanent-count-slot");
  for (const node of slot?.querySelectorAll<HTMLElement>("*") ?? []) {
    const anchor = read(node, "data-permanent-count-anchor");
    if (anchor != null && anchor !== "fan" && read(node, "data-permanent-card") != null) return node;
  }
  return null;
}
