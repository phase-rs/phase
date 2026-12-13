import { type RefObject, useLayoutEffect } from "react";

/** What the action rail draws over the board. */
const RAIL_PARTS =
  "[data-testid='turn-status-line'], button:not(.corner-action-offers button), .corner-action-offers, " +
  ".corner-action-panel, [data-combat-phase-indicator]";
/** Clear board kept between a card and the rail. */
const RAIL_GAP_PX = 8;
/** A padded row stays padded until it is this far clear, so a small shift cannot flip it. */
const RELEASE_PX = 24;

interface Footprint { left: number; top: number; bottom: number }

/**
 * The rail's parts on the board's right-hand side, each where the player has put the rail but at
 * its unscaled size where the narrow rail limits enlargement.
 */
function railFootprints(rail: HTMLElement, area: DOMRect): Footprint[] {
  const box = rail.getBoundingClientRect();
  if (!rail.offsetWidth || !box.width) return [];
  const scale = box.width / rail.offsetWidth;
  // On the narrow rail the saved enlargement is limited by the cards' positions (GamePage), so
  // reserving the enlarged box would push them away and let it grow again.
  const column = rail.querySelector("[data-corner-controls]");
  const limited = column !== null && getComputedStyle(column).getPropertyValue("--rail-clears-board").trim() === "1";
  const painted = limited ? 1 / scale : 1;
  const x = (at: number) => box.right - (box.right - at) * painted;
  const y = (at: number) => box.bottom - (box.bottom - at) * painted;
  return Array.from(rail.querySelectorAll(RAIL_PARTS)).flatMap((part) => {
    const rect = part.getBoundingClientRect();
    // A first-run hint is transient: the board does not make room for it.
    if (!rect.width || !rect.height || part.closest("[data-rail-nudge]")) return [];
    const footprint = { left: x(rect.left), top: y(rect.top), bottom: y(rect.bottom) };
    const centre = (footprint.left + x(rect.right)) / 2;
    return centre > area.left + area.width / 2 && footprint.left > area.left ? [footprint] : [];
  });
}

/**
 * Pads the rows of the viewer's battlefield (`[data-rail-yield]`) that reach down into the action
 * rail, so their cards lay out beside it instead of under it. Rows above the rail keep the full width.
 */
export function useRailFootprintReserve(areaRef: RefObject<HTMLElement | null>, enabled: boolean, seat: number): void {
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
        // A zoomed seat (split view) paints its pixels smaller than it lays them out.
        const zoom = row.offsetWidth ? box.width / row.offsetWidth : 1;
        // Cards that wrap past a height-capped row still reach down.
        const reachDown = Math.max(box.bottom, box.top + row.scrollHeight * zoom);
        const slack = row.dataset.railPadded === undefined ? 0 : RELEASE_PX;
        // Each row makes room only for the parts level with it.
        const reach = Math.max(0, ...footprints
          .filter(({ top, bottom }) => reachDown > top - slack && box.top < bottom)
          .map(({ left }) => box.right - left + RAIL_GAP_PX));
        const padding = reach > RAIL_GAP_PX ? `${Math.ceil(reach / zoom)}px` : "";
        if (row.style.paddingRight === padding) continue;
        row.style.paddingRight = padding;
        delete row.dataset.railCrowded;
        // The CSS keeps a narrowed row's support cards side by side (index.css).
        if (padding) row.dataset.railPadded = "";
        else delete row.dataset.railPadded;
      }
      // Where the support cards' own width would push the row's end back under the rail, let them wrap.
      for (const row of rows()) {
        const middle = row.querySelector<HTMLElement>("[data-debug-label='Middle Row']");
        if (middle && row.dataset.railPadded !== undefined && middle.scrollWidth > middle.clientWidth + 1) {
          row.dataset.railCrowded = "";
        }
      }
      shiftPlate();
    };
    // The viewer's plate and its phase chips float over the rows, centred. Where a padded row has
    // moved its cards under them, they move with the row (half its padding) and drop below any
    // card the narrowed row leaves no gap for. A plate the player has dragged stays put: the rail
    // wraps around it, so moving it too would feed back into the footprint.
    const shiftPlate = () => {
      const plate = area.querySelector<HTMLElement>("[data-player-hud-anchor]");
      if (!plate) return;
      resized.observe(plate);
      // Decided from where the plate sits unmoved, or a move would undo its own cause.
      plate.style.removeProperty("--rail-shift");
      plate.style.removeProperty("--rail-drop");
      const widget = plate.querySelector<HTMLElement>("[data-flex-zone='playerHud']");
      if (widget && getComputedStyle(widget).transform !== "none") return;
      // The phase chips hang outside the anchor's own box, so each thing it draws is asked.
      const drawn = () => Array.from(plate.querySelectorAll("*"), (part) => part.getBoundingClientRect())
        .filter((rect) => rect.width && rect.height);
      const cards = Array.from(area.querySelectorAll("[data-rail-yield] [data-permanent-card]"), (card) => card.getBoundingClientRect());
      const under = () => drawn().flatMap((part) => cards
        .filter((card) => card.left < part.right && card.right > part.left && card.top < part.bottom && card.bottom > part.top)
        .map((card) => card.bottom - part.top));
      if (under().length === 0) return;
      const box = plate.getBoundingClientRect();
      const shift = Math.max(0, ...Array.from(rows(), (row) => {
        const { top, bottom } = row.getBoundingClientRect();
        return box.bottom > top && box.top < bottom ? Number.parseFloat(row.style.paddingRight) / 2 || 0 : 0;
      }));
      plate.style.setProperty("--rail-shift", `${shift}px`);
      // Never off the screen.
      const drop = Math.min(Math.max(0, ...under()), window.innerHeight - Math.max(0, ...drawn().map((rect) => rect.bottom)));
      if (drop > 0) plate.style.setProperty("--rail-drop", `${drop}px`);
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
        delete row.dataset.railCrowded;
      }
      const plate = area.querySelector<HTMLElement>("[data-player-hud-anchor]");
      plate?.style.removeProperty("--rail-shift");
      plate?.style.removeProperty("--rail-drop");
    };
  }, [areaRef, enabled, seat]);
}
