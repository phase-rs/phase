import { type RefObject, useLayoutEffect } from "react";

/** What the action rail draws over the board. */
const RAIL_PARTS =
  "[data-testid='turn-status-line'], [data-mobile-action-right] button, .corner-action-panel, [data-combat-phase-indicator]";
/** Clear board kept between a card and the rail. */
const RAIL_GAP_PX = 8;
/** A padded row stays padded until it is this far clear, so a small shift cannot flip it. */
const RELEASE_PX = 24;

interface Footprint { left: number; top: number; bottom: number }

/**
 * The rail's parts that sit in a right-hand column beside the board, each at its docked, unscaled
 * box. A part reaching across most of the width (the portrait phone rail) is below the board.
 */
function railFootprints(rail: HTMLElement, area: DOMRect): Footprint[] {
  const box = rail.getBoundingClientRect();
  if (!rail.offsetWidth || !box.width) return [];
  const scale = box.width / rail.offsetWidth;
  const { transform } = getComputedStyle(rail);
  const { e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
  // On the narrow rail the saved enlargement is limited by the cards' positions (GamePage), so
  // reserving the enlarged box would push them away and let it grow again.
  const column = rail.querySelector("[data-corner-controls]");
  const limited = column !== null && getComputedStyle(column).getPropertyValue("--rail-clears-board").trim() === "1";
  const painted = limited ? 1 / scale : 1;
  const x = (at: number) => box.right - e - (box.right - at) * painted;
  const y = (at: number) => box.bottom - f - (box.bottom - at) * painted;
  return Array.from(rail.querySelectorAll(RAIL_PARTS)).flatMap((part) => {
    const rect = part.getBoundingClientRect();
    // A first-run hint is transient: the board does not make room for it.
    if (!rect.width || !rect.height || part.closest("[data-rail-nudge]")) return [];
    const footprint = { left: x(rect.left), top: y(rect.top), bottom: y(rect.bottom) };
    return footprint.left > area.left + area.width / 4 ? [footprint] : [];
  });
}

/**
 * Pads the rows of the viewer's battlefield (`[data-rail-yield]`) that reach down into the action
 * rail, so their cards lay out beside it instead of under it. Rows above the rail keep the full width.
 */
export function useRailFootprintReserve(areaRef: RefObject<HTMLElement | null>, enabled: boolean): void {
  useLayoutEffect(() => {
    const area = areaRef.current;
    if (!enabled || !area) return;
    const rows = () => area.querySelectorAll<HTMLElement>("[data-rail-yield]");
    let rail: HTMLElement | null = null;
    let frame = 0;
    const schedule = () => {
      frame ||= window.requestAnimationFrame(() => {
        frame = 0;
        reserve();
      });
    };
    const resized = new ResizeObserver(schedule);
    // Enlarging or moving the rail writes the rail's own style, and its parts mount and leave.
    // Nothing inside is watched for restyling: an animating control would re-measure every frame.
    const changed = new MutationObserver(schedule);
    const reserve = () => {
      const current = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']");
      if (current !== rail) {
        changed.disconnect();
        rail = current;
        if (rail) {
          resized.observe(rail);
          changed.observe(rail, { attributes: true, attributeFilter: ["style", "class"] });
          const column = rail.querySelector("[data-mobile-action-right]");
          if (column) changed.observe(column, { childList: true, subtree: true });
        }
      }
      // A part can change width inside a column that keeps its own (the status line's words).
      for (const part of rail?.querySelectorAll(RAIL_PARTS) ?? []) resized.observe(part);
      const footprints = rail ? railFootprints(rail, area.getBoundingClientRect()) : [];
      for (const row of rows()) {
        resized.observe(row);
        const box = row.getBoundingClientRect();
        const slack = row.dataset.railPadded === undefined ? 0 : RELEASE_PX;
        // Each row makes room only for the parts level with it.
        const reach = Math.max(0, ...footprints
          .filter(({ top, bottom }) => box.bottom > top - slack && box.top < bottom)
          .map(({ left }) => box.right - left + RAIL_GAP_PX));
        const padding = reach > RAIL_GAP_PX ? `${Math.ceil(reach)}px` : "";
        if (row.style.paddingRight === padding) continue;
        row.style.paddingRight = padding;
        // The CSS shares a narrowed row's width by content (index.css).
        if (padding) row.dataset.railPadded = "";
        else delete row.dataset.railPadded;
      }
    };
    resized.observe(area);
    reserve();
    // The rail mounts after the board on a fresh load.
    schedule();
    return () => {
      resized.disconnect();
      changed.disconnect();
      window.cancelAnimationFrame(frame);
      for (const row of rows()) {
        row.style.paddingRight = "";
        delete row.dataset.railPadded;
      }
    };
  }, [areaRef, enabled]);
}
