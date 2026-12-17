import { type RefObject, useLayoutEffect } from "react";
import { scrollportRect, visibleRect } from "../utils/visibleRect.ts";
import { choosePlateSpot, resetPlateAdjustment } from "./railPlateSpot.ts";
import { HAND_FAN_RESTING_Y } from "../components/hand/handFanPresentation.ts";

/** What the action rail draws over the board. */
export const RAIL_PARTS =
  "[data-testid='turn-status-line'], button:not(.corner-action-offers button), .corner-action-offers, " +
  ".corner-action-panel, [data-combat-phase-indicator]";
/** Clear board kept between a card and the rail. */
const RAIL_GAP_PX = 8;
const RESTING_ROW_GAP = 32;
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

/**
 * The rail's parts that can lie on the board, each where the player has put the rail. Docked, only
 * the parts on the right-hand side count (the portrait phone rail runs across the bottom); dragged
 * away, any part over the board does.
 */
function railFootprints(rail: HTMLElement, area: DOMRect): Footprint[] {
  const box = rail.getBoundingClientRect();
  if (!rail.offsetWidth || !box.width) return [];
  // A rail the player has dragged away counts as painted wherever it now is.
  // Docked, the saved enlargement is the reserved track's own width (plan.railScale,
  // GamePage's own authority now) - never clamped by the cards' positions, so unlike
  // the retired board-clearing scale cap this never has to unscale the footprint
  // (Astra F5, 2026-12-14: that cap's CSS producer, --rail-clears-board, is gone).
  const { transform, pointerEvents } = getComputedStyle(rail);
  const { e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
  const docked = e === 0 && f === 0;
  const dock = rail.closest("[data-action-dock]");
  const clip = dock && getComputedStyle(dock).overflowY === "auto" ? scrollportRect(dock) : null;
  const parts = Array.from(rail.querySelectorAll(RAIL_PARTS));
  // In Customize Layout the whole outline captures the drag, gaps included.
  if (pointerEvents === "auto") parts.push(rail);
  return parts.flatMap((part) => {
    const rect = part.getBoundingClientRect();
    // A first-run hint is transient: the board does not make room for it.
    if (!rect.width || !rect.height || part.closest("[data-rail-nudge]")) return [];
    const footprint = clip ? {
      left: Math.max(rect.left, clip.left), right: Math.min(rect.right, clip.right),
      top: Math.max(rect.top, clip.top), bottom: Math.min(rect.bottom, clip.bottom),
    } : { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom };
    if (footprint.left >= footprint.right || footprint.top >= footprint.bottom) return [];
    const centre = (footprint.left + footprint.right) / 2;
    const onBoard = docked
      ? centre > area.left + area.width / 2 && footprint.left > area.left
      : footprint.right > area.left && footprint.left < area.right;
    return onBoard ? [footprint] : [];
  });
}

/**
 * The player's cards in a row: faces, piles (their count badges hang outside the face),
 * collapsed-zone tiles and the commander dock.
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
    if (!enabled || !area) return;
    const rows = () => area.querySelectorAll<HTMLElement>("[data-rail-yield]");
    let rail: HTMLElement | null = null;
    let dock: Element | null = null;
    let frame = 0;
    const schedule = () => {
      frame ||= window.requestAnimationFrame(() => {
        frame = 0;
        reserve();
      });
    };
    // The log can change the column width before the cards finish sliding.
    // The last transform frame changes no box size, so measure once more
    // after the move. Row padding itself must not re-arm the timer.
    let settle = 0;
    const scheduleSettled = () => {
      schedule();
      window.clearTimeout(settle);
      settle = window.setTimeout(schedule, SETTLE_MS);
    };
    const resized = new ResizeObserver((entries) => {
      if (entries.some(({ target }) => target === area || target === rail || target === dock)) scheduleSettled();
      else schedule();
    });
    // Enlarging or moving the rail writes the rail's own style, and its parts mount and leave.
    // Nothing inside is watched for restyling: an animating control would re-measure every frame.
    const changed = new MutationObserver(schedule);
    const reserve = () => {
      // Evaluate the unlifted row, so a correction never cancels its own
      // cause. Keep main's 32px bottom gap where no card meets the fan.
      const grid = area.closest("[data-board-grid]");
      const hand = grid?.querySelector<HTMLElement>("[data-player-hand]");
      const clearance = parseFloat(getComputedStyle(area).getPropertyValue("--local-hand-clearance")) || 0;
      // In the editor the grips and labels occupy the full row. Use the
      // complete reservation so a moving divider cannot move its own track.
      const fan = hand && clearance > RESTING_ROW_GAP && !area.querySelector("[data-flex-splitter]") ? hand : null;
      const handGap = (fan: HTMLElement) => {
        let gap = RESTING_ROW_GAP;
        const ribbon = fan.getBoundingClientRect();
        const organizer = fan.querySelector("[data-hand-organizer]")?.getBoundingClientRect();
        // Only the resting fan matters. Do not follow a card on hover.
        const top = ribbon.top + HAND_FAN_RESTING_Y;
        for (const card of area.querySelectorAll<HTMLElement>("[data-rail-yield] [data-seat-rows-scroller] :is([data-permanent-card], [data-command-dock], [data-zone-summary])")) {
          const box = visibleRect(card);
          if (!box.width || !box.height || box.left >= ribbon.right || box.right <= ribbon.left) continue;
          const edge = organizer?.width && box.left < organizer.right && box.right > organizer.left
            ? Math.min(top, organizer.top - 10) : top;
          gap = Math.max(gap, Math.min(RESTING_ROW_GAP + box.bottom - edge + 4, clearance));
        }
        return gap;
      };
      let lifted = false;
      const restoreScroll = new Map<HTMLElement, [number, number]>();
      if (fan) {
        resized.observe(fan);
        for (const view of area.querySelectorAll<HTMLElement>("[data-seat-rows-scroller]")) {
          if (view.scrollLeft || view.scrollTop) restoreScroll.set(view, [view.scrollLeft, view.scrollTop]);
        }
        area.style.setProperty("--local-hand-gap", `${RESTING_ROW_GAP}px`);
      } else area.style.removeProperty("--local-hand-gap");
      const current = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']");
      if (current !== rail) {
        changed.disconnect();
        if (dock) resized.unobserve(dock);
        dock?.removeEventListener("scroll", schedule);
        rail = current;
        dock = rail?.closest("[data-action-dock]") ?? null;
        if (dock) resized.observe(dock);
        // Scrolling a tall rail moves its controls without resizing them.
        dock?.addEventListener("scroll", schedule, { passive: true });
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
      // The compact viewer fits around the rail. Publish the controls'
      // screen rects, never the zoom-dependent padding of the seat itself.
      if (area.hasAttribute("data-fit-middle-row")) {
        const key = footprints.flatMap(Object.values).map(Math.round).join();
        if (area.dataset.fitRail !== key) area.dataset.fitRail = key;
      }
      for (const row of rows()) {
        resized.observe(row);
        // The editor's alignment buttons sit at the edge of a cell even when
        // its cards are aligned away from the rail. Keep them clickable too.
        const cards = row.querySelectorAll(`${CARD_SURFACES}, [data-cell-align], [data-flex-splitter="lands-support"]`);
        for (const card of cards) resized.observe(card);
        const box = row.getBoundingClientRect();
        const scroller = row.querySelector<HTMLElement>("[data-seat-rows-scroller]");
        const zoom = row.offsetWidth ? box.width / row.offsetWidth : 1;
        // Making room shrinks and moves the cards, which would then look clear of the rail. So a
        // padded row is decided again only when the rail, the row, its columns or its cards have changed.
        const question = [
          zoom, scroller?.scrollTop, scroller?.scrollLeft,
          ...[box.left, box.width, box.height, box.top, cards.length, ...footprints.flatMap(Object.values)].map(Math.round),
          ...Array.from(row.querySelectorAll<HTMLElement>("[data-flex-zone], [data-debug-label='Middle Row'] > *"),
            (column) => `${column.className} ${column.style.flexGrow}`),
          row.querySelectorAll("[data-exile-ghost]").length,
        ].join();
        if (row.dataset.railPadded === question) continue;
        // Temporarily widening a wrapped row can collapse its scroll range.
        // Restore the reader's position after the final wrapping pass.
        if (scroller && !restoreScroll.has(scroller) && (scroller.scrollTop || scroller.scrollLeft)) {
          restoreScroll.set(scroller, [scroller.scrollLeft, scroller.scrollTop]);
        }
        row.style.paddingRight = "";
        row.style.paddingLeft = "";
        const cell = row.querySelector<HTMLElement>("[data-command-cell]");
        cell?.style.removeProperty("right");
        const command = cell?.querySelector<HTMLElement>("[data-command-dock='player']");
        const measureCards = () => {
          const viewport = scroller && scrollportRect(scroller);
          return Array.from(cards, (element) => {
            const card = painted(element);
            if (!viewport) return card;
            return {
              left: Math.max(card.left, viewport.left), right: Math.min(card.right, viewport.right),
              top: Math.max(card.top, viewport.top), bottom: Math.min(card.bottom, viewport.bottom),
            };
          });
        };
        const boxes = measureCards();
        const visible = (card: Footprint) => card.left < card.right && card.top < card.bottom;
        const visibleHeight = (card: Footprint) => visible(card) ? card.bottom - card.top : 0;
        const crosses = (card: Footprint, part: Footprint) => visible(card) &&
          card.right > part.left - RAIL_GAP_PX && card.left < part.right && card.top < part.bottom && card.bottom > part.top;
        const underRail = (card: Footprint) => footprints.some(part => crosses(card, part));
        const under = boxes.some(underRail);
        // A narrower rail can wrap the status onto a line just above the
        // panel. Use the hand's existing vertical allowance when it clears
        // that line, instead of pushing the whole command row sideways too.
        // A deliberately moved rail still gets space at its chosen position.
        if (under && fan && command && scroller && dock?.hasAttribute("data-rail-docked") && zoom > 0) {
          let lift = 0;
          for (const card of boxes) for (const part of footprints) {
            if (crosses(card, part)) lift = Math.max(lift, card.bottom - part.top + 4);
          }
          const needed = Math.max(handGap(fan), RESTING_ROW_GAP + Math.ceil(lift / zoom));
          if (needed <= clearance) {
            // A capped row can shrink instead of moving. Measure the final
            // layout, including the organizer gap. A clipped card must not
            // disappear from the collision test just because the row shrank.
            area.style.setProperty("--local-hand-gap", `${needed}px`);
            const clear = measureCards().every((card, i) =>
              !underRail(card) && visibleHeight(card) >= visibleHeight(boxes[i]) - 0.5);
            if (clear) {
              lifted = true;
              delete row.dataset.railPadded;
              delete row.dataset.railLeft;
              delete row.dataset.railCrowded;
              continue;
            }
            area.style.setProperty("--local-hand-gap", `${RESTING_ROW_GAP}px`);
          }
        }
        // Then make room for every part level with the row, wherever its cards move to: on whichever
        // side of the row that takes less of it (the right, unless the player dragged the rail left).
        const top = Math.min(box.top, ...boxes.map((card) => card.top));
        const bottom = Math.max(row.getBoundingClientRect().bottom, ...boxes.map((card) => card.bottom));
        const level = under ? footprints.filter((part) => bottom > part.top && top < part.bottom) : [];
        const fromRight = Math.max(0, ...level.map((part) => box.right - part.left + RAIL_GAP_PX));
        const fromLeft = Math.max(0, ...level.map((part) => part.right - box.left + RAIL_GAP_PX));
        const side = fromLeft < fromRight ? "paddingLeft" : "paddingRight";
        const reach = Math.min(fromLeft, fromRight);
        // The command dock is outside the lands/support split. If it alone
        // reaches the rail, use the free end of the row without moving the
        // divider. Fall back to padding when another surface needs that gap.
        if (command && cell?.matches(":last-child") && side === "paddingRight" && reach > RAIL_GAP_PX && zoom > 0) {
          const shift = Math.ceil(reach / zoom);
          const dock = painted(command);
          const left = dock.left - shift * zoom;
          const right = dock.right - shift * zoom;
          if (left >= box.left && boxes.every((card, i) =>
            !visible(card) || command.contains(cards[i]) || (!underRail(card) &&
              (card.right + RAIL_GAP_PX <= left || card.left >= right + RAIL_GAP_PX)))) {
            // The compact launcher has its own chrome zoom. Move the cell
            // in the row's coordinate space, keeping its label attached.
            cell.style.right = `${shift}px`;
            delete row.dataset.railPadded;
            delete row.dataset.railLeft;
            delete row.dataset.railCrowded;
            continue;
          }
        }
        const padding = reach > RAIL_GAP_PX ? `${Math.ceil(reach / zoom)}px` : "";
        row.style[side] = padding;
        row.toggleAttribute("data-rail-left", !!padding && side === "paddingLeft");
        if (padding) row.dataset.railPadded = question;
        else delete row.dataset.railPadded;
        // Whatever changed may have left room for the support cards' own width again.
        delete row.dataset.railCrowded;
      }
      // Where the support cards' own width would push the row's end back under the rail, let them wrap.
      for (const row of rows()) {
        const middle = row.querySelector<HTMLElement>("[data-debug-label='Middle Row']");
        if (middle && row.dataset.railPadded !== undefined && middle.scrollWidth > middle.clientWidth + 1) {
          row.dataset.railCrowded = "";
        }
      }
      if (fan && !lifted) area.style.setProperty("--local-hand-gap", `${handGap(fan)}px`);
      for (const [scroller, [left, top]] of restoreScroll) {
        if (scroller.scrollLeft !== left) scroller.scrollLeft = left;
        if (scroller.scrollTop !== top) scroller.scrollTop = top;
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
      const widget = plate.querySelector<HTMLElement>("[data-flex-zone='playerHud']");
      // Framer writes the first translate before React marks the drag.
      // Preserve automatic clearance through that frame and until release.
      const placed = widget?.hasAttribute("data-hud-placed");
      if (widget && (widget.hasAttribute("data-widget-dragging") ||
        (!placed && getComputedStyle(widget).transform !== "none"))) return;
      resetPlateAdjustment(plate);
      if (placed) return;
      // The phase chips hang outside the anchor's own box, so each thing it draws is asked.
      const drawn = () => Array.from(plate.querySelectorAll("*"), (part) => part.getBoundingClientRect())
        .filter((rect) => rect.width && rect.height);
      const portrait = dock?.hasAttribute("data-portrait-dock");
      // A portrait gap may run all the way to the commander or a collapsed
      // zone. Count protruding expand buttons and the creature launcher
      // individually so the gap between them stays available.
      const surfaces = portrait
        ? `[data-rail-yield] :is(${CARD_SURFACES}, [data-board-surface] button, [data-creature-overview] button)`
        : "[data-rail-yield] [data-permanent-card]";
      const cards = Array.from(area.querySelectorAll(surfaces), (card) => card.getBoundingClientRect())
        .filter((rect) => rect.width && rect.height);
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
      // The portrait dock takes height instead of width. A short board
      // above an open log can still put the plate over a creature.
      if (shift === 0 && !portrait) return;
      plate.style.setProperty("--rail-shift", `${shift}px`);
      // Rects are screen pixels; a zoomed seat (split view) lays the plate's margins out in its own.
      const zoom = area.offsetWidth ? area.getBoundingClientRect().width / area.offsetWidth : 1;
      // The move must not carry it onto a hand card: those are obstacles to the gap search too.
      const hand = Array.from(document.querySelectorAll("[data-hand-card]"), (card) => card.getBoundingClientRect());
      const bounds = area.getBoundingClientRect();
      const spot = choosePlateSpot(drawn(), cards, hand, bounds.left, portrait ? bounds : undefined);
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
    const arrived = new MutationObserver((records) => {
      // Flashes and effects mount and leave all game long: only cards and columns matter here.
      if (!records.some((record) => record.type === "attributes"
        ? (record.target as Element).matches("[data-flex-zone]")
        // The columns themselves changing places moves cards without adding or removing one.
        : (record.target as Element).matches("[data-debug-label='Middle Row']") ||
          [...record.addedNodes, ...record.removedNodes].some(holdsCard))) return;
      scheduleSettled();
    });
    arrived.observe(area, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "style", "data-hud-placed"] });

    resized.observe(area);
    area.addEventListener("scroll", schedule, true);
    reserve();
    // The rail mounts after the board on a fresh load.
    schedule();
    return () => {
      resized.disconnect();
      area.removeEventListener("scroll", schedule, true);
      changed.disconnect();
      dock?.removeEventListener("scroll", schedule);
      arrived.disconnect();
      window.clearTimeout(settle);
      window.cancelAnimationFrame(frame);
      delete area.dataset.fitRail;
      area.style.removeProperty("--local-hand-gap");
      for (const row of rows()) {
        row.style.paddingRight = "";
        row.style.paddingLeft = "";
        delete row.dataset.railPadded;
        delete row.dataset.railLeft;
        delete row.dataset.railCrowded;
        row.querySelector<HTMLElement>("[data-command-cell]")?.style.removeProperty("right");
      }
      const plate = area.querySelector<HTMLElement>("[data-player-hud-anchor]");
      if (plate) resetPlateAdjustment(plate);
    };
  }, [areaRef, enabled, seat]);
}
