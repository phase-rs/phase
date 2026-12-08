export type FocusTarget = HTMLElement | SVGElement;

export function isRendered(
  element: Element,
  container: Element | null = null,
): boolean {
  for (
    let current: Element | null = element;
    current;
    current = current.parentElement
  ) {
    const style = window.getComputedStyle(current);
    if (
      current.hasAttribute("hidden") ||
      current.hasAttribute("inert") ||
      current.getAttribute("aria-hidden") === "true" ||
      style.display === "none" ||
      style.visibility === "hidden" ||
      style.visibility === "collapse" ||
      style.contentVisibility === "hidden"
    ) {
      return false;
    }

    if (current instanceof HTMLDetailsElement && !current.open) {
      const summary = Array.from(current.children).find(
        (child) => child.tagName === "SUMMARY",
      );
      if (!summary?.contains(element)) return false;
    }
    if (current === container) break;
  }
  return true;
}

export function isEffectivelyDisabled(element: Element): boolean {
  if (element.matches(":disabled")) return true;

  for (
    let ancestor = element.parentElement;
    ancestor;
    ancestor = ancestor.parentElement
  ) {
    if (
      ancestor.tagName !== "FIELDSET" ||
      !ancestor.hasAttribute("disabled")
    ) {
      continue;
    }
    const firstLegend = Array.from(ancestor.children).find(
      (child) => child.tagName === "LEGEND",
    );
    if (!firstLegend?.contains(element)) return true;
  }
  return false;
}

export function isFocusTargetAvailable(
  target: FocusTarget | null | undefined,
): target is FocusTarget {
  return Boolean(
    target?.isConnected &&
      !(target instanceof HTMLInputElement && target.type === "hidden") &&
      !isEffectivelyDisabled(target) &&
      isRendered(target),
  );
}

const TABBABLE_SELECTOR = [
  "a[href]",
  "area[href]",
  "button",
  'input:not([type="hidden"])',
  "select",
  "textarea",
  "audio[controls]",
  "video[controls]",
  "summary",
  '[contenteditable]:not([contenteditable="false"])',
  "[tabindex]",
].join(",");

function isRadioGroupTabStop(
  element: HTMLElement,
  candidates: HTMLElement[],
): boolean {
  if (!(element instanceof HTMLInputElement) || element.type !== "radio" || !element.name) {
    return true;
  }

  const group = candidates.filter(
    (candidate): candidate is HTMLInputElement =>
      candidate instanceof HTMLInputElement &&
      candidate.type === "radio" &&
      candidate.name === element.name &&
      candidate.form === element.form,
  );
  return element === (group.find((radio) => radio.checked) ?? group[0]);
}

function isEmbeddedBrowsingContext(element: Element): boolean {
  // Keyboard events from an embedded document cannot reach this React-owned
  // containment authority, so admitting it would create a one-way Tab escape.
  return element.matches("iframe, object, embed");
}

/** The tab stops inside `container`, in the order Tab visits them: what native Tab reaches
 *  (tabIndex 0 or more, enabled, rendered, one stop per radio group), positive tabIndex first. */
export function tabbableElements(container: HTMLElement): HTMLElement[] {
  const candidates = Array.from(
    container.querySelectorAll<HTMLElement>(TABBABLE_SELECTOR),
  ).filter(
    (element) =>
      element.tabIndex >= 0 &&
      !isEmbeddedBrowsingContext(element) &&
      !isEffectivelyDisabled(element) &&
      isRendered(element, container),
  );

  return candidates
    .filter((element) => isRadioGroupTabStop(element, candidates))
    .map((element, documentOrder) => ({ element, documentOrder }))
    .sort((left, right) => {
      const leftTabIndex = left.element.tabIndex;
      const rightTabIndex = right.element.tabIndex;
      if (leftTabIndex > 0 || rightTabIndex > 0) {
        if (leftTabIndex === rightTabIndex) {
          return left.documentOrder - right.documentOrder;
        }
        if (leftTabIndex === 0) return 1;
        if (rightTabIndex === 0) return -1;
        return leftTabIndex - rightTabIndex;
      }
      return left.documentOrder - right.documentOrder;
    })
    .map(({ element }) => element);
}

/** The stop Tab reaches after `anchor` and everything inside it, in the tab order of `stops`
 *  (as `tabbableElements` gives it), passing over any stop `skip` names. Where neither `anchor`
 *  nor anything inside it is a stop, Tab goes on from its place in the document. */
export function tabStopAfter(
  anchor: HTMLElement,
  stops: HTMLElement[],
  skip: (element: HTMLElement) => boolean = () => false,
): HTMLElement | undefined {
  const eligible = (element: HTMLElement) =>
    !anchor.contains(element) && !skip(element);
  let last = -1;
  stops.forEach((element, index) => {
    if (anchor.contains(element)) last = index;
  });
  if (last >= 0) return stops.slice(last + 1).find(eligible);
  return stops.find(
    (element) =>
      eligible(element) &&
      Boolean(
        anchor.compareDocumentPosition(element) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ),
  );
}
