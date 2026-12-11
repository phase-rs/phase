import { useLayoutEffect, type RefObject } from "react";

const TABLET_OR_LARGER = "(min-width: 700px) and (min-height: 700px)";
const SPLIT_PORTRAIT = "(width < 64rem) and (orientation: portrait)";
const GAP_PX = 8;
// The right dock always may spend 42% of the board. On wider boards it may
// spend more, while the lands, support and command tracks keep this much, so a
// rail the player scaled up is only shrunk where it cannot fit beside them.
const RIGHT_DOCK_SHARE = 0.42;
const MIN_ROWS_PX = 500;

/** The scale the docked rail is drawn at. Fitting may only take back an
 * enlargement: the rail is never drawn under its own size (or under a smaller
 * saved scale), so no control gets smaller than the player left it. */
export function fittedRailScale(requested: number, widest: number): number {
  if (widest >= requested) return requested;
  return Math.max(Math.min(1, requested), Math.floor(widest * 100) / 100);
}

/** Reserve horizontal room in the local lower rows for the docked controls
 * that reach up to them. Measure against the area's bottom, not the cards:
 * wrapping the rows in response must not change the reserve. */
export function useDockedRailClearance(layoutRef: RefObject<HTMLDivElement | null>, enabled: boolean) {
  useLayoutEffect(() => {
    const layout = layoutRef.current;
    if (!enabled || !layout) return;
    const board = layout.closest("[data-game-board-column]");
    const rail = board?.querySelector<HTMLElement>("[data-flex-zone='actionRail']");
    const right = rail?.querySelector("[data-mobile-action-right]");
    if (!rail || !right) return;

    const viewport = matchMedia(TABLET_OR_LARGER);
    const portrait = matchMedia(SPLIT_PORTRAIT);
    let left: Element | null = null;
    let fit = 1;
    const applyFit = (next: number) => {
      if (Math.abs(next - fit) < 0.0001) return;
      fit = next;
      // The side controls portaled into the rail counter this fit, as they do
      // the saved scale, so a fitted rail never shrinks their 44px targets.
      if (fit === 1) {
        rail.style.removeProperty("scale");
        rail.style.removeProperty("--rail-fit");
      } else {
        rail.style.scale = String(fit);
        rail.style.setProperty("--rail-fit", String(fit));
      }
    };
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
        const bottom = bounds.bottom - parseFloat(getComputedStyle(layout).paddingBottom) + GAP_PX;
        const split = portrait.matches;
        const requestedScale = matrix?.a ?? 1;
        const railBounds = rail.getBoundingClientRect();
        const rightLimit = Math.floor(Math.max(bounds.width * RIGHT_DOCK_SHARE, bounds.width - MIN_ROWS_PX));

        // Held at its floor the rail cannot give up more width, so the rows
        // reserve all of it.
        let atFloor = false;
        if (split) {
          // This rail already fills the board. Enlarging from its center would
          // push the docked left and right controls past their viewport edges.
          applyFit(fittedRailScale(requestedScale, 1) / requestedScale);
        } else {
          const scale = requestedScale * fit;
          const room = rightLimit - (bounds.right - railBounds.right) - GAP_PX;
          let maxScale = requestedScale;
          for (const child of right.children) {
            if (child.hasAttribute("data-rail-nudge")) continue;
            const box = child.getBoundingClientRect();
            if (!box.width || !box.height) continue;
            const reach = (railBounds.right - box.left) / scale;
            const rise = (railBounds.bottom - box.top) / scale;
            // A child can use more horizontal room while it is still below
            // the cards. Otherwise fit the dock to the width budget, not the cards
            // to the rail. Leave the saved scale intact for wider or moved docks.
            const fitsWidth = room / reach;
            const staysBelow = (railBounds.bottom - bottom) / rise;
            maxScale = Math.min(maxScale, Math.max(fitsWidth, staysBelow));
          }
          const fittedScale = fittedRailScale(requestedScale, maxScale);
          atFloor = fittedScale > maxScale;
          applyFit(fittedScale / requestedScale);
        }

        const leftCluster = left?.getBoundingClientRect();
        if (leftCluster?.width && leftCluster.top < bottom) {
          insetLeft = Math.ceil(leftCluster.right - bounds.left + GAP_PX);
        }
        for (const child of right.children) {
          if (child.hasAttribute("data-rail-nudge")) continue;
          const box = child.getBoundingClientRect();
          if (!box.width || !box.height || box.top >= bottom) continue;
          insetRight = Math.max(insetRight, Math.ceil(bounds.right - box.left + GAP_PX));
        }
        if (!split && !atFloor) insetRight = Math.min(insetRight, rightLimit);
      } else {
        applyFit(1);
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
      left = rail.querySelector("[data-mobile-action-left]");
      if (left) resize.observe(left);
      for (const child of right.children) resize.observe(child);
      measure();
    };
    const children = new MutationObserver(observeControls);
    children.observe(right, { childList: true });
    children.observe(rail, { childList: true });
    const position = new MutationObserver(measure);
    position.observe(rail, { attributes: true, attributeFilter: ["style"] });
    viewport.addEventListener("change", measure);
    portrait.addEventListener("change", measure);
    observeControls();
    return () => {
      resize.disconnect();
      children.disconnect();
      position.disconnect();
      viewport.removeEventListener("change", measure);
      portrait.removeEventListener("change", measure);
      applyFit(1);
      layout.style.removeProperty("--local-rail-left");
      layout.style.removeProperty("--local-rail-right");
      layout.style.removeProperty("--local-rail-cell-basis");
    };
  }, [layoutRef, enabled]);
}
