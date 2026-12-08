import { useLayoutEffect, type RefObject } from "react";

const TABLET_OR_LARGER = "(min-width: 700px) and (min-height: 700px)";
const GAP_PX = 8;

/** Reserve horizontal room in the local lower rows for the docked controls
 * that reach up to them. Measure against the area's bottom, not the cards:
 * wrapping the rows in response must not change the reserve. */
export function useDockedRailClearance(layoutRef: RefObject<HTMLDivElement | null>, enabled: boolean) {
  useLayoutEffect(() => {
    const layout = layoutRef.current;
    if (!enabled || !layout) return;
    const board = layout.closest("[data-game-board-column]");
    const rail = board?.querySelector("[data-flex-zone='actionRail']");
    const right = rail?.querySelector("[data-mobile-action-right]");
    const left = rail?.querySelector("[data-mobile-action-left]");
    if (!rail || !right) return;

    const viewport = matchMedia(TABLET_OR_LARGER);
    let lastLeft = 0;
    let lastRight = 0;
    const measure = () => {
      let insetLeft = 0;
      let insetRight = 0;
      // A manually moved rail is no longer docked. Keep custom placements
      // independent of the default board's column widths.
      const transform = viewport.matches ? getComputedStyle(rail).transform : "none";
      const matrix = transform === "none" ? null : new DOMMatrixReadOnly(transform);
      if (viewport.matches && (!matrix || (matrix.e === 0 && matrix.f === 0))) {
        const bounds = layout.getBoundingClientRect();
        const bottom = bounds.bottom - parseFloat(getComputedStyle(layout).paddingBottom);
        const leftCluster = left?.getBoundingClientRect();
        if (leftCluster?.width && leftCluster.top < bottom + GAP_PX) {
          insetLeft = Math.ceil(leftCluster.right - bounds.left + GAP_PX);
        }
        for (const child of right.children) {
          if (child.hasAttribute("data-rail-nudge")) continue;
          const box = child.getBoundingClientRect();
          if (!box.width || !box.height || box.top >= bottom + GAP_PX) continue;
          insetRight = Math.max(insetRight, Math.ceil(bounds.right - box.left + GAP_PX));
        }
      }
      // Use spare width in the sparser cell before wrapping cards. The saved
      // ratio still divides the space left over from the cells' preferred widths.
      if (Boolean(insetLeft || insetRight) !== Boolean(lastLeft || lastRight)) {
        if (insetLeft || insetRight) layout.style.setProperty("--local-rail-cell-basis", "max-content");
        else layout.style.removeProperty("--local-rail-cell-basis");
      }
      if (insetLeft !== lastLeft) {
        layout.style.setProperty("--local-rail-left", `${insetLeft}px`);
        lastLeft = insetLeft;
      }
      if (insetRight !== lastRight) {
        layout.style.setProperty("--local-rail-right", `${insetRight}px`);
        lastRight = insetRight;
      }
    };

    const resize = new ResizeObserver(measure);
    const observeControls = () => {
      resize.disconnect();
      resize.observe(layout);
      if (left) resize.observe(left);
      for (const child of right.children) resize.observe(child);
      measure();
    };
    const children = new MutationObserver(observeControls);
    children.observe(right, { childList: true });
    const position = new MutationObserver(measure);
    position.observe(rail, { attributes: true, attributeFilter: ["style"] });
    viewport.addEventListener("change", measure);
    observeControls();
    return () => {
      resize.disconnect();
      children.disconnect();
      position.disconnect();
      viewport.removeEventListener("change", measure);
      layout.style.removeProperty("--local-rail-left");
      layout.style.removeProperty("--local-rail-right");
      layout.style.removeProperty("--local-rail-cell-basis");
    };
  }, [layoutRef, enabled]);
}
