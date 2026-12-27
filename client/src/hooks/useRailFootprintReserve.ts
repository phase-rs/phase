import { createContext, type RefObject, useLayoutEffect, useRef } from "react";
import { onlyFadingPictures } from "../components/board/cornerFading.ts";
import { attachmentPeekPx, EXILE_GHOST_OFFSET_PX, PERMANENT_BADGE_OUTSET_PX } from "../components/board/tapGeometry.ts";
import { SCROLLPORT } from "../components/board/useTiltClearance.ts";
import { decorationScale, screenScale } from "../utils/screenScale.ts";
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
  const rects = [card, ...card.querySelectorAll("*")].map((part) => part.getBoundingClientRect())
    .filter((rect) => rect.width && rect.height);
  return {
    left: Math.min(...rects.map((rect) => rect.left)), right: Math.max(...rects.map((rect) => rect.right)),
    top: Math.min(...rects.map((rect) => rect.top)), bottom: Math.max(...rects.map((rect) => rect.bottom)),
  };
}

export const DockedRailReserveContext = createContext(false);

const CREATURE_YIELD = "[data-rail-yield][data-debug-label='Creatures']";
const measuredAreas = new WeakSet<HTMLElement>();
const BUDGET_ATTRIBUTE = "data-rail-line-width";
const BUDGET_SELECTOR = `[${BUDGET_ATTRIBUTE}]`;
const SIDE_FAN = "[data-fan-reserve]:not([data-fan-down])";
const RESERVE_INPUT = `${BUDGET_SELECTOR}, ${SIDE_FAN}`;
/** One fixed margin per edge: the largest resting badge or peek, including its ring. */
export const RAIL_CREATURE_EDGE_PX = Math.max(PERMANENT_BADGE_OUTSET_PX, attachmentPeekPx(0), 2 * EXILE_GHOST_OFFSET_PX + 2);

/** Decorated rows keep the gutter even when the dock is below the lane. */
function dockedReach(rail: HTMLElement, pane: DOMRect, lane: DOMRect | null, parts: NodeListOf<Element>): number {
  const column = rail.querySelector("[data-corner-controls]");
  let reach = 0;
  for (const part of parts) {
    if (part.closest("[data-rail-nudge]")) continue;
    const { left, right, top, bottom, width, height } = part.getBoundingClientRect();
    // The hint is the first child of the bottom-anchored column. It can lift the siblings above
    // that column, but not the controls inside it. Always count those siblings' horizontal reach.
    const canLift = column !== null && !column.contains(part);
    if (width && height && (!lane || canLift ||
        Math.min(Math.round(bottom), Math.round(lane.bottom)) > Math.max(Math.round(top), Math.round(lane.top))) &&
        (left + right) / 2 > pane.left + pane.width / 2) {
      reach = Math.max(reach, pane.right - left + RAIL_GAP_PX);
    }
  }
  return reach;
}

export function useDockedRailReserve(areaRef: RefObject<HTMLElement | null>, enabled: boolean, seat: number): void {
  useLayoutEffect(() => {
    const area = areaRef.current;
    const pane = area?.parentElement;
    if (!enabled || !area || !pane) return;
    const row = area.querySelector<HTMLElement>(CREATURE_YIELD);
    if (!row) return;
    row.style.paddingLeft = ""; // The measured reserve can yield to either side.
    let rail: HTMLElement | null = null;
    let frame = 0;
    const schedule = () => {
      frame ||= requestAnimationFrame(() => { frame = 0; reserve(); });
    };
    const resized = new ResizeObserver(schedule);
    const railChanged = new MutationObserver((records) => { if (!onlyFadingPictures(records)) schedule(); });
    const reserve = () => {
      const current = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']");
      if (current !== rail) {
        railChanged.disconnect();
        resized.disconnect();
        resized.observe(pane);
        // The lane's border box tracks adjacent rows, but not the padding we write.
        resized.observe(row, { box: "border-box" });
        rail = current;
        if (rail) {
          resized.observe(rail);
          railChanged.observe(rail, { childList: true, subtree: true });
        }
      }
      let padding = "";
      const line = row.querySelector(BUDGET_SELECTOR);
      const budget = line?.getAttribute(BUDGET_ATTRIBUTE);
      if (rail && budget) {
        const parts = rail.querySelectorAll(RAIL_PARTS);
        parts.forEach((part) => resized.observe(part));
        const box = pane.getBoundingClientRect();
        const css = getComputedStyle(area);
        const scale = screenScale();
        const decorated = budget === "decorated";
        const reach = dockedReach(rail, box, decorated ? null : row.getBoundingClientRect(), parts);
        const inset = parseFloat(css.paddingRight) || 0;
        if (reach > inset && (decorated || budget === "pile" || Number(budget) / 2 + reach >= box.width / 2)) {
          const edge = RAIL_CREATURE_EDGE_PX * scale;
          let width = Math.ceil(reach - inset + edge);
          if (decorated && line) {
            let fan = 0;
            for (const card of row.querySelectorAll<HTMLElement>(SIDE_FAN)) fan += Number(card.dataset.fanReserve);
            if (fan > 0) {
              // Trade only the distant dock's spare gutter for the fan's horizontal margin.
              const level = dockedReach(rail, box, row.getBoundingClientRect(), parts);
              const floor = level > inset ? Math.ceil(level - inset + edge) : 0;
              width = Math.max(floor, width - fan * decorationScale(line));
            }
          }
          if (width > 0) padding = `${width}px`;
        }
      }
      if (row.style.paddingRight !== padding) row.style.paddingRight = padding;
      if (!padding) delete row.dataset.railPadded;
      else if (row.dataset.railPadded !== "dock") row.dataset.railPadded = "dock";
    };
    const arrived = new MutationObserver((records) => {
      // The new face can paint this frame, before another animation callback.
      if (records.some((record) => record.type === "attributes" ||
        [...record.addedNodes, ...record.removedNodes].some((node) =>
          node instanceof Element && (node.matches(RESERVE_INPUT) || node.querySelector(RESERVE_INPUT))))) reserve();
    });
    arrived.observe(row, { childList: true, subtree: true, attributeFilter: [BUDGET_ATTRIBUTE, "data-fan-reserve", "data-fan-down"] });
    reserve();
    schedule();
    return () => {
      arrived.disconnect();
      railChanged.disconnect();
      resized.disconnect();
      cancelAnimationFrame(frame);
      // Leave the gutter for the measured pass (or its cleanup) until it can save scroll.
      if (!measuredAreas.has(area) || !area.contains(row) || !row.matches(CREATURE_YIELD)) row.style.paddingRight = "";
      delete row.dataset.railPadded;
    };
  }, [areaRef, enabled, seat]);
}

/**
 * The rail's parts that can lie on the board, each where the player has put the rail. Docked, only
 * the parts on the right-hand side count (the portrait phone rail runs across the bottom); dragged
 * away, any part over the board does. Docked on the narrow rail they count at their unscaled size.
 */
function railFootprints(rail: HTMLElement, area: DOMRect): Footprint[] {
  const box = rail.getBoundingClientRect();
  if (!rail.offsetWidth || !box.width) return [];
  const scale = box.width / rail.offsetWidth;
  // On the narrow rail the saved enlargement is limited by the cards' positions (GamePage), so
  // reserving the enlarged box would push them away and let it grow again.
  const column = rail.querySelector("[data-corner-controls]");
  // A rail the player has dragged away counts as painted: its limit is measured from the dock
  // (GamePage), which says nothing about where it now is.
  const { transform } = getComputedStyle(rail);
  const { e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
  const docked = e === 0 && f === 0;
  const limited = docked &&
    column !== null && getComputedStyle(column).getPropertyValue("--rail-clears-board").trim() === "1";
  const unscale = limited ? 1 / scale : 1;
  const x = (at: number) => box.right - (box.right - at) * unscale;
  const y = (at: number) => box.bottom - (box.bottom - at) * unscale;
  return Array.from(rail.querySelectorAll(RAIL_PARTS)).flatMap((part) => {
    const rect = part.getBoundingClientRect();
    // A first-run hint is transient: the board does not make room for it.
    if (!rect.width || !rect.height || part.closest("[data-rail-nudge]")) return [];
    const footprint = { left: x(rect.left), right: x(rect.right), top: y(rect.top), bottom: y(rect.bottom) };
    const centre = (footprint.left + footprint.right) / 2;
    const onBoard = docked
      ? centre > area.left + area.width / 2 && footprint.left > area.left
      : footprint.right > area.left && footprint.left < area.right;
    return onBoard ? [footprint] : [];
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
export function useRailFootprintReserve(areaRef: RefObject<HTMLElement | null>, enabled: boolean, seat: number, countedCreatures: boolean): void {
  const usesCountedReserve = useRef(countedCreatures);
  const remeasureCreatures = useRef<(() => void) | null>(null);
  useLayoutEffect(() => {
    usesCountedReserve.current = countedCreatures;
    if (!countedCreatures) remeasureCreatures.current?.();
  }, [countedCreatures]);

  useLayoutEffect(() => {
    const area = areaRef.current;
    if (!enabled || !area) return;
    const rows = (creaturesOnly = false) => area.querySelectorAll<HTMLElement>(creaturesOnly ? CREATURE_YIELD : "[data-rail-yield]");
    const counted = (row: HTMLElement) => usesCountedReserve.current && row.matches(CREATURE_YIELD);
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
    // The corner buttons' fading pictures come and go inside it too (useCornerMotion): they are not controls, and
    // measuring the board again when one ends would land in the middle of a card's movement.
    const changed = new MutationObserver((records) => {
      if (!onlyFadingPictures(records)) schedule();
    });
    const reserve = (creaturesOnly = false) => {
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
      const question = (row: HTMLElement, cards: NodeListOf<Element>, box: DOMRect) => {
        return [
          ...[box.width, box.height, box.top, cards.length, ...footprints.flatMap(Object.values)].map(Math.round),
          ...Array.from(row.querySelectorAll<HTMLElement>("[data-flex-zone], [data-debug-label='Middle Row'] > *"),
            (column) => `${column.className} ${column.style.flexGrow}`),
          row.querySelectorAll("[data-exile-ghost]").length,
        ].join();
      };
      // Late overflow can add wrapping, but only a new gutter decision can remove it.
      const wrapSupport = (row: HTMLElement) => {
        if (row.dataset.railCrowded !== undefined) return false;
        const middle = row.querySelector<HTMLElement>("[data-debug-label='Middle Row']");
        if (!middle || middle.scrollWidth <= middle.clientWidth + 1) return false;
        row.dataset.railCrowded = "";
        return true;
      };
      const decide = (row: HTMLElement, cards: NodeListOf<Element>) => {
        // Measuring without the gutter can unwrap a line and clamp a panel's scroll position.
        const offsets = Array.from(row.querySelectorAll<HTMLElement>(SCROLLPORT),
          (port) => ({ port, top: port.scrollTop, left: port.scrollLeft }));
        row.style.paddingRight = "";
        row.style.paddingLeft = "";
        delete row.dataset.railPadded;
        delete row.dataset.railCrowded;
        const box = row.getBoundingClientRect();
        // A zoomed seat (split view) paints its pixels smaller than it lays them out.
        const zoom = row.offsetWidth ? box.width / row.offsetWidth : 1;
        const boxes = Array.from(cards, painted);
        const under = footprints.some((part) => boxes.some((card) =>
          card.right > part.left - RAIL_GAP_PX && card.left < part.right && card.top < part.bottom && card.bottom > part.top));
        // Then make room for every part level with the row, wherever its cards move to: on whichever
        // side of the row that takes less of it (the right, unless the player dragged the rail left).
        const bottom = Math.max(box.bottom, ...boxes.map((card) => card.bottom));
        const level = under ? footprints.filter((part) => bottom > part.top && box.top < part.bottom) : [];
        const fromRight = Math.max(0, ...level.map((part) => box.right - part.left + RAIL_GAP_PX));
        const fromLeft = Math.max(0, ...level.map((part) => part.right - box.left + RAIL_GAP_PX));
        const side = fromLeft < fromRight ? "paddingLeft" : "paddingRight";
        const reach = Math.min(fromLeft, fromRight);
        const padding = reach > RAIL_GAP_PX ? `${Math.ceil(reach / zoom)}px` : "";
        if (padding) {
          row.style[side] = padding;
          row.dataset.railPadded = "";
          wrapSupport(row);
        }
        for (const { port, top, left } of offsets) {
          if (port.scrollTop !== top) port.scrollTop = top;
          if (port.scrollLeft !== left) port.scrollLeft = left;
        }
      };
      const lanes = [];
      let changedLayout = false;
      for (const row of rows(creaturesOnly)) {
        resized.observe(row);
        const cards = row.querySelectorAll(CARD_SURFACES);
        for (const card of cards) resized.observe(card);
        if (counted(row)) continue; // Still observed for the plate shift below.
        const padded = row.dataset.railPadded;
        const box = padded === undefined ? null : row.getBoundingClientRect();
        const hit = box !== null && padded === question(row, cards, box);
        if (hit && !wrapSupport(row)) {
          lanes.push({ row, cards, box, decided: false });
          continue;
        }
        if (!hit) decide(row, cards);
        changedLayout ||= padded !== undefined || row.dataset.railPadded !== undefined;
        lanes.push({ row, cards, box: row.getBoundingClientRect(), decided: true });
      }
      // A later gutter can move an earlier lane across a control. Follow such changes for at
      // most one trip through the lanes, so mutually dependent wraps cannot chase each other.
      for (let pass = 1; changedLayout && pass < lanes.length; pass++) {
        let moved = false;
        for (const lane of lanes) {
          const { row, cards, box } = lane;
          const now = row.getBoundingClientRect();
          if (now.top === box.top && now.left === box.left && now.height === box.height && now.width === box.width) continue;
          decide(row, cards);
          lane.box = row.getBoundingClientRect();
          lane.decided = true;
          moved = true;
        }
        if (!moved) break;
      }
      // Cache the layout the next observer will see, including wrapping caused by our own gutter.
      for (const { row, cards, decided } of lanes) {
        if (decided && row.dataset.railPadded !== undefined) row.dataset.railPadded = question(row, cards, row.getBoundingClientRect());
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
      plate.style.removeProperty("scale");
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
        ? (record.target as Element).matches("[data-flex-zone]")
        // The columns themselves changing places moves cards without adding or removing one.
        : (record.target as Element).matches("[data-debug-label='Middle Row']") ||
          [...record.addedNodes, ...record.removedNodes].some(holdsCard))) return;
      schedule();
      window.clearTimeout(settle);
      settle = window.setTimeout(schedule, SETTLE_MS);
    });
    arrived.observe(area, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "style"] });

    resized.observe(area);
    measuredAreas.add(area);
    remeasureCreatures.current = () => reserve(true);
    reserve();
    // The rail mounts after the board on a fresh load.
    schedule();
    return () => {
      measuredAreas.delete(area);
      remeasureCreatures.current = null;
      resized.disconnect();
      changed.disconnect();
      arrived.disconnect();
      window.clearTimeout(settle);
      window.cancelAnimationFrame(frame);
      for (const row of rows()) {
        if (row.dataset.railPadded === "dock") continue;
        row.style.paddingRight = "";
        row.style.paddingLeft = "";
        delete row.dataset.railPadded;
        delete row.dataset.railCrowded;
      }
      const plate = area.querySelector<HTMLElement>("[data-player-hud-anchor]");
      plate?.style.removeProperty("--rail-shift");
      plate?.style.removeProperty("--rail-drop");
      plate?.style.removeProperty("scale");
    };
  }, [areaRef, enabled, seat]);
}
