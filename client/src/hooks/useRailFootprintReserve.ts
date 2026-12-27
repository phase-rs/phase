import { type RefObject, useLayoutEffect } from "react";
import { onlyFadingPictures } from "../components/board/cornerFading.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { choosePlateSpot } from "./railPlateSpot.ts";

/** What the action rail draws over the board. */
const RAIL_PARTS =
  "[data-testid='turn-status-line'], button:not(.corner-action-offers button, .corner-action-fading button), .corner-action-offers, " +
  ".corner-action-panel, [data-combat-phase-indicator], [data-commander-home] [data-command-dock]";
/** Clear board kept between a card and the rail. */
const RAIL_GAP_PX = 8;
/** Long enough for a card that is sliding into place to arrive. */
const SETTLE_MS = 450;

interface Footprint { left: number; right: number; top: number; bottom: number }

/** A card as painted, with the badges that hang outside its own box. */
function painted(card: Element): { left: number; right: number; top: number; bottom: number } {
  const rects = [card.getBoundingClientRect(), ...Array.from(card.querySelectorAll("*"), (part) => part.getBoundingClientRect())]
    .filter((rect) => rect.width && rect.height);
  return {
    left: Math.min(...rects.map((rect) => rect.left)), right: Math.max(...rects.map((rect) => rect.right)),
    top: Math.min(...rects.map((rect) => rect.top)), bottom: Math.max(...rects.map((rect) => rect.bottom)),
  };
}

/** Reach into the pane in screen pixels, independent of the cards it contains. */
function dockedReach(rail: HTMLElement, pane: DOMRect, floor: number, scale: number): number {
  const box = rail.getBoundingClientRect();
  const css = getComputedStyle(rail);
  const column = rail.querySelector<HTMLElement>("[data-corner-controls]");
  const hint = column?.querySelector("[data-rail-nudge]");
  // A first-run hint must not change the budget. In the bottom-anchored
  // column its slot lifts only the rail siblings above the column.
  let hintSlot = 0;
  if (hint && column && css.flexDirection === "column") {
    const columnStyle = getComputedStyle(column);
    hintSlot = hint.getBoundingClientRect().height / scale
      + (parseFloat(columnStyle.rowGap) || 0) * (Number(columnStyle.zoom) || 1);
  }
  // Honour the pane/bar cap, but ignore the painted cap imposed by cards.
  const saved = usePreferencesStore.getState().flexLayout.scales?.actionRail ?? 1;
  const projection = Math.min(saved, parseFloat(css.getPropertyValue("--rail-layout-scale-cap")) || Infinity);
  const originX = box.left + (parseFloat(css.transformOrigin) || 0) * scale;
  let reach = 0;
  for (const part of Array.from(rail.querySelectorAll(RAIL_PARTS))) {
    if (part.closest("[data-rail-nudge]")) continue;
    const rect = part.getBoundingClientRect();
    if (!rect.width || !rect.height) continue;
    const drop = column?.contains(part) ? 0 : hintSlot;
    const top = box.bottom + ((rect.top - box.bottom) / scale + drop) * projection;
    const bottom = box.bottom + ((rect.bottom - box.bottom) / scale + drop) * projection;
    const left = originX + (rect.left - originX) / scale * projection;
    const right = originX + (rect.right - originX) / scale * projection;
    if (top < floor && bottom > pane.top && left < pane.right && (left + right) / 2 > pane.left + pane.width / 2) {
      reach = Math.max(reach, pane.right - left + RAIL_GAP_PX);
    }
  }
  return reach;
}

function reserveDockedRows(area: HTMLElement, pane: HTMLElement, rail: HTMLElement, scale: number, rows: NodeListOf<HTMLElement>) {
  const box = pane.getBoundingClientRect();
  const css = getComputedStyle(area);
  // The outer pane fills the battlefield track. Only the inner seat zooms;
  // using the pane and the authored inset avoids reading any fitted row.
  const reach = dockedReach(rail, box, box.bottom - (parseFloat(css.paddingBottom) || 0), scale);
  const zoom = Number(css.zoom) || 1;
  const inset = (parseFloat(css.paddingRight) || 0) * zoom;
  for (const row of Array.from(rows)) {
    let padding = "";
    if (reach > inset) {
      if (row.matches("[data-debug-label='Creatures']")) {
        const width = Number(row.querySelector<HTMLElement>("[data-rail-line-width]")?.dataset.railLineWidth ?? 0);
        if (width > 0 && width / 2 + reach >= box.width / 2) padding = `${Math.ceil((reach - inset) / zoom)}px`;
      } else if (row.hasAttribute("data-rail-occupied") || row.querySelector("[data-command-dock]")) {
        padding = `${Math.ceil((reach - inset) / zoom)}px`;
      }
      if (padding) {
        // Reserve the declared edge outsets, not the last card after wrapping.
        let outset = 0;
        row.querySelectorAll<HTMLElement>("[data-rail-card-outset]").forEach((part) => {
          outset = Math.max(outset, Number(part.dataset.railCardOutset));
        });
        if (outset) padding = `${Math.ceil((reach - inset + outset) / zoom)}px`;
      }
    }
    if (row.style.paddingLeft) row.style.paddingLeft = "";
    if (row.style.paddingRight !== padding) row.style.paddingRight = padding;
    if (!padding) delete row.dataset.railPadded;
    else if (row.dataset.railPadded !== "dock") row.dataset.railPadded = "dock";
    delete row.dataset.railCrowded;
  }
}

/** Dragged rails and split seats still yield by painted overlap. */
function railFootprints(rail: HTMLElement, area: DOMRect, docked: boolean): Footprint[] {
  const box = rail.getBoundingClientRect();
  if (!rail.offsetWidth || !box.width) return [];
  const column = docked ? rail.querySelector("[data-corner-controls]") : null;
  const limited = column !== null && getComputedStyle(column).getPropertyValue("--rail-clears-board").trim() === "1";
  const unscale = limited ? rail.offsetWidth / box.width : 1;
  return Array.from(rail.querySelectorAll(RAIL_PARTS)).flatMap((part) => {
    const rect = part.getBoundingClientRect();
    if (!rect.width || !rect.height || part.closest("[data-rail-nudge]")) return [];
    const left = box.right - (box.right - rect.left) * unscale;
    const right = box.right - (box.right - rect.right) * unscale;
    const onBoard = docked ? (left + right) / 2 > area.left + area.width / 2 && left > area.left
      : right > area.left && left < area.right;
    return onBoard ? [{
      left, right, top: box.bottom - (box.bottom - rect.top) * unscale, bottom: box.bottom - (box.bottom - rect.bottom) * unscale,
    }] : [];
  });
}

/**
 * The player's cards in a row: faces, piles, collapsed-zone tiles and the commander dock.
 */
const CARD_SURFACES = "[data-permanent-card], [data-board-surface], [data-zone-summary], " +
  "[data-command-dock] [data-object-id], [data-command-dock] button";
/** What those paint, with the exiled cards a face shows beside it. */
const CARD_PAINT = `${CARD_SURFACES}, [data-exile-ghost]`;
/** Whether a subtree that came or went holds any of that. */
const holdsCard = (node: Node) =>
  node instanceof Element && (node.matches(CARD_PAINT) || node.querySelector(CARD_PAINT) !== null);

/**
 * Pads a row of the viewer's battlefield (`[data-rail-yield]`) whose cards would lie under the
 * action rail, so they lay out beside it. A row whose cards are clear of the rail is left alone.
 */
export function useRailFootprintReserve(areaRef: RefObject<HTMLElement | null>, enabled: boolean, seat: number): void {
  useLayoutEffect(() => {
    const area = areaRef.current;
    const pane = area?.parentElement;
    if (!enabled || !area || !pane) return;
    const rows = () => area.querySelectorAll<HTMLElement>("[data-rail-yield]");
    let rail: HTMLElement | null = null;
    let usesPaintedOverlap = false;
    const resetPlate = (plate = area.querySelector<HTMLElement>("[data-player-hud-anchor]")) => {
      plate?.style.removeProperty("--rail-shift");
      plate?.style.removeProperty("--rail-drop");
      plate?.style.removeProperty("scale");
    };
    let frame = 0;
    const schedule = () => {
      frame ||= window.requestAnimationFrame(() => {
        frame = 0;
        reserve();
      });
    };
    const resized = new ResizeObserver(schedule);
    const paintResized = new ResizeObserver(schedule);
    // Enlarging or moving the rail writes the rail's own style, and its parts mount and leave.
    // Nothing inside is watched for restyling: an animating control would re-measure every frame.
    // The corner buttons' fading pictures come and go inside it too (useCornerMotion): they are not controls, and
    // measuring the board again when one ends would land in the middle of a card's movement.
    const changed = new MutationObserver((records) => {
      if (!onlyFadingPictures(records)) schedule();
    });
    const reserve = () => {
      const current = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']");
      if (current !== rail) {
        changed.disconnect();
        if (rail) resized.unobserve(rail);
        rail = current;
        if (rail) {
          resized.observe(rail);
          changed.observe(rail, { attributes: true, attributeFilter: ["style", "class"], childList: true });
          for (const part of Array.from(rail.children)) changed.observe(part, { childList: true, subtree: true });
        }
      }
      let docked = false;
      if (rail) {
        // A status line can change width without resizing its column.
        rail.querySelectorAll(RAIL_PARTS).forEach((part) => resized.observe(part));
        const { transform } = getComputedStyle(rail);
        const { a, e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
        docked = e === 0 && f === 0;
        if (docked && area.hasAttribute("data-docked-rail-reserve")) {
          if (usesPaintedOverlap) {
            paintResized.disconnect();
            // The compact rail can wrap around the HUD; don't let a plate
            // displacement computed from the cards feed into its budget.
            resetPlate();
          }
          usesPaintedOverlap = false;
          window.clearTimeout(settle);
          reserveDockedRows(area, pane, rail, a, rows());
          return;
        }
      }
      usesPaintedOverlap = true;
      const footprints = rail ? railFootprints(rail, area.getBoundingClientRect(), docked) : [];
      for (const row of Array.from(rows())) {
        paintResized.observe(row);
        const cards = row.querySelectorAll(CARD_SURFACES);
        cards.forEach((card) => paintResized.observe(card));
        const box = row.getBoundingClientRect();
        // Making room shrinks and moves the cards, which would then look clear of the rail. So a
        // padded row is decided again only when the rail, the row, its columns or its cards have changed.
        const question = [
          ...[box.width, box.height, box.top, cards.length, ...footprints.flatMap(Object.values)].map(Math.round),
          ...Array.from(row.querySelectorAll<HTMLElement>("[data-flex-zone], [data-debug-label='Middle Row'] > *"),
            (column) => `${column.className} ${column.style.flexGrow}`),
          row.querySelectorAll("[data-exile-ghost]").length,
        ].join();
        if (row.dataset.railPadded === question) continue;
        row.style.paddingRight = "";
        row.style.paddingLeft = "";
        // A zoomed seat (split view) paints its pixels smaller than it lays them out.
        const zoom = row.offsetWidth ? row.getBoundingClientRect().width / row.offsetWidth : 1;
        const boxes = Array.from(cards, painted);
        const under = footprints.some((part) => boxes.some((card) =>
          card.right > part.left - RAIL_GAP_PX && card.left < part.right && card.top < part.bottom && card.bottom > part.top));
        // Then make room for every part level with the row, wherever its cards move to: on whichever
        // side of the row that takes less of it (the right, unless the player dragged the rail left).
        const bottom = Math.max(row.getBoundingClientRect().bottom, ...boxes.map((card) => card.bottom));
        const level = under ? footprints.filter((part) => bottom > part.top && box.top < part.bottom) : [];
        const fromRight = Math.max(0, ...level.map((part) => box.right - part.left + RAIL_GAP_PX));
        const fromLeft = Math.max(0, ...level.map((part) => part.right - box.left + RAIL_GAP_PX));
        const side = fromLeft < fromRight ? "paddingLeft" : "paddingRight";
        const reach = Math.min(fromLeft, fromRight);
        const padding = reach > RAIL_GAP_PX ? `${Math.ceil(reach / zoom)}px` : "";
        row.style[side] = padding;
        if (padding) row.dataset.railPadded = question;
        else delete row.dataset.railPadded;
        // Whatever changed may have left room for the support cards' own width again.
        delete row.dataset.railCrowded;
      }
      // Where the support cards' own width would push the row's end back under the rail, let them wrap.
      for (const row of Array.from(rows())) {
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
      paintResized.observe(plate);
      // Decided from where the plate sits unmoved, or a move would undo its own cause.
      resetPlate(plate);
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
      // Only a row that made room can have moved a card under the plate.
      // Negative where the room was made on the left.
      const shift = Array.from(rows(), (row) => {
        const { top, bottom } = row.getBoundingClientRect();
        if (box.bottom <= top || box.top >= bottom || row.dataset.railPadded === undefined) return 0;
        return ((Number.parseFloat(row.style.paddingRight) || 0) - (Number.parseFloat(row.style.paddingLeft) || 0)) / 2;
      }).reduce((most, next) => (Math.abs(next) > Math.abs(most) ? next : most), 0);
      if (shift === 0) return;
      plate.style.setProperty("--rail-shift", `${shift}px`);
      // Rects are screen pixels; a zoomed seat (split view) lays the plate's margins out in its own.
      const zoom = area.offsetWidth ? area.getBoundingClientRect().width / area.offsetWidth : 1;
      // The move must not carry it onto a hand card: those are obstacles to the gap search too.
      const hand = Array.from(document.querySelectorAll("[data-hand-card]"), (card) => card.getBoundingClientRect());
      const spot = choosePlateSpot(drawn(), cards, hand, area.getBoundingClientRect().left);
      if (spot) {
        if (spot.left !== 0) plate.style.setProperty("--rail-shift", `${shift + spot.left / zoom}px`);
        if (spot.up !== 0) plate.style.setProperty("--rail-drop", `${-spot.up / zoom}px`);
        if (spot.scale < 1) plate.style.scale = String(spot.scale);
        return;
      }
      // Never off the screen, nor down over the hand.
      const floor = Math.min(window.innerHeight, ...hand.map((card) => card.top));
      const drop = Math.min(Math.max(0, ...under()), floor - Math.max(0, ...drawn().map((rect) => rect.bottom)));
      if (drop > 0) plate.style.setProperty("--rail-drop", `${drop / zoom}px`);
    };

    // A card arriving or leaving need not resize its row, nor a column the layout editor realigns
    // or resizes (its alignment is a class, its share of the row an inline style).
    let settle = 0;
    const arrived = new MutationObserver((records) => {
      // Flashes and effects mount and leave all game long: only cards and columns matter here.
      if (!records.some((record) => record.type === "attributes"
        ? (record.attributeName !== "style" && record.attributeName !== "class") || (record.target as Element).matches("[data-flex-zone]")
        // The columns themselves changing places moves cards without adding or removing one.
        : (record.target as Element).matches("[data-debug-label='Middle Row']") ||
          Array.from(record.addedNodes).some(holdsCard) || Array.from(record.removedNodes).some(holdsCard))) return;
      schedule();
      if (usesPaintedOverlap) {
        window.clearTimeout(settle);
        settle = window.setTimeout(schedule, SETTLE_MS);
      }
    });
    arrived.observe(area, { childList: true, subtree: true, attributes: true,
      attributeFilter: ["class", "style", "data-docked-rail-reserve", "data-rail-line-width", "data-rail-card-outset", "data-rail-occupied"] });

    resized.observe(pane);
    resized.observe(area);
    const stopScale = usePreferencesStore.subscribe((next, prev) => {
      if (next.flexLayout.scales?.actionRail !== prev.flexLayout.scales?.actionRail) schedule();
    });
    reserve();
    // The rail mounts after the board on a fresh load.
    schedule();
    return () => {
      resized.disconnect();
      paintResized.disconnect();
      changed.disconnect();
      arrived.disconnect();
      stopScale();
      window.clearTimeout(settle);
      window.cancelAnimationFrame(frame);
      for (const row of Array.from(rows())) {
        row.style.paddingRight = "";
        row.style.paddingLeft = "";
        delete row.dataset.railPadded;
        delete row.dataset.railCrowded;
      }
      resetPlate();
    };
  }, [areaRef, enabled, seat]);
}
