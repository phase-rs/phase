import { type RefObject, useLayoutEffect, useRef } from "react";
import { onlyFadingPictures } from "../components/board/cornerFading.ts";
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

/**
 * A row's cards as they will be painted once they have come to rest. A card on its way is drawn through a passing
 * transform (the layout animation's glide, an attacker's step), which is taken away for the length of the measurement:
 * only a tapped card's turn stays. All of it happens within one task, so no frame shows it.
 */
function paintedAtRest(row: HTMLElement, cards: Iterable<Element>): ReturnType<typeof painted>[] {
  const moving = Array.from(row.querySelectorAll<HTMLElement>("[data-permanent-card]"), (card) => ({
    card,
    was: card.style.transform,
    rest: card.dataset.tapAngle ? `rotate(${card.dataset.tapAngle}deg)` : "none",
  })).filter(({ was, rest }) => was && was !== rest);
  try {
    for (const { card, rest } of moving) card.style.setProperty("transform", rest, "important");
    return Array.from(cards, painted);
  } finally {
    for (const { card, was } of moving) card.style.transform = was;
  }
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
 *
 * `laidOut` names what the seat lays out: its permanents as the game has them, the piles they are drawn as and the
 * player's layout preferences. A
 * padded row is decided again only when that, the rail, the seat's area, the row's width, its columns or what the
 * player has opened or folded change: never for where the cards are drawn or how the area is shared between the rows,
 * which its own padding changes. A row that answered to its own padding would pad and unpad itself every frame. The
 * area counts so that a row decided while the board was still being laid out is asked again once the area has its
 * final place.
 */
export function useRailFootprintReserve(areaRef: RefObject<HTMLElement | null>, enabled: boolean, seat: number, laidOut: string): void {
  const laidOutRef = useRef(laidOut);
  const lookAgainRef = useRef<() => void>(() => undefined);
  useLayoutEffect(() => {
    laidOutRef.current = laidOut;
    // Not every change of it resizes anything, so it asks for a look itself.
    lookAgainRef.current();
  }, [laidOut]);
  useLayoutEffect(() => {
    const area = areaRef.current;
    if (!enabled || !area) return;
    const rows = () => area.querySelectorAll<HTMLElement>("[data-rail-yield]");
    // The first look after a change can measure a card still gliding to its place, and a padded row is not asked the
    // same question twice. So the look made once things settle asks it afresh, one time for each change of the
    // permanents or piles. Those come from the game, so no padding can ask again.
    let settledFor = laidOutRef.current;
    let afresh = false;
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
      // Where the seat's area stands: set by the screen's split and the hand, never by a row's padding.
      const seatArea = area.getBoundingClientRect();
      const footprints = rail ? railFootprints(rail, seatArea) : [];
      // What the rows below each row hold as this look finds them. Their room can grow them and lift the row above,
      // whose cards take their new size only after that: it is then asked once more. No row below depends on a row
      // above, so this cannot go round.
      const found = Array.from(rows());
      const roomBelow = found.map((_, index) => found.slice(index + 1).map((below) =>
        `${below.style.paddingLeft}/${below.style.paddingRight}/${below.dataset.railCrowded ?? ""}`).join());
      // Every row whose question has changed lets go of its room before any row is measured, so no row is judged
      // against what another one still holds.
      const asking = found.map((row, index) => {
        resized.observe(row);
        const box = row.getBoundingClientRect();
        // Making room shrinks and moves the cards, which would then look clear of the rail, and changes
        // how tall the rows are. So none of that is part of the question a padded row was padded for.
        const question = [
          ...[box.width, seatArea.top, seatArea.height, ...footprints.flatMap(Object.values)].map(Math.round),
          laidOutRef.current,
          roomBelow[index],
          ...Array.from(row.querySelectorAll<HTMLElement>("[data-flex-zone], [data-debug-label='Middle Row'] > *"),
            (column) => `${column.className} ${column.style.flexGrow}`),
          // Piles the player opened and zones shown as one tile: set by the player's controls, the cards there are and
          // the kind of screen, never by the room kept.
          ...Array.from(row.querySelectorAll("[data-expanded-groups]"), (line) => line.getAttribute("data-expanded-groups")),
          row.querySelectorAll("[data-zone-summary]").length,
          row.querySelectorAll("[data-exile-ghost]").length,
        ].join();
        if (afresh || row.dataset.railPadded !== question) {
          row.style.paddingRight = "";
          row.style.paddingLeft = "";
          delete row.dataset.railPadded;
          delete row.dataset.railCrowded;
        }
        return { row, question };
      });
      afresh = false;
      // From the bottom row up. A row that makes room can grow taller (its support cards wrap), which lifts the rows
      // above it: they are judged where that leaves them. No row below depends on a row above.
      for (const { row, question } of asking.reverse()) {
        const cards = row.querySelectorAll(CARD_SURFACES);
        for (const card of cards) resized.observe(card);
        const box = row.getBoundingClientRect();
        // For the same question a padded row only ever takes more room, so the rows cannot take turns.
        const asked = row.dataset.railPadded === question;
        const held = asked
          ? Math.max(Number.parseFloat(row.style.paddingRight) || 0, Number.parseFloat(row.style.paddingLeft) || 0)
          : 0;
        // A zoomed seat (split view) paints its pixels smaller than it lays them out.
        const zoom = row.offsetWidth ? row.getBoundingClientRect().width / row.offsetWidth : 1;
        // A padded row is past asking whether a card would be under the rail: only its own extent can ask for more.
        const boxes = asked ? [] : paintedAtRest(row, cards);
        const under = asked || footprints.some((part) => boxes.some((card) =>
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
        if (!asked || Number.parseFloat(padding) > held) {
          row.style.paddingRight = "";
          row.style.paddingLeft = "";
          row.style[side] = padding;
          if (padding) row.dataset.railPadded = question;
          else delete row.dataset.railPadded;
          // Whatever changed may have left room for the support cards' own width again.
          delete row.dataset.railCrowded;
        }
        // Where the support cards' own width would push the row's end back under the rail, let them wrap.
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
    const settled = () => {
      afresh ||= settledFor !== laidOutRef.current;
      settledFor = laidOutRef.current;
      schedule();
    };
    const arrived = new MutationObserver((records) => {
      // Flashes and effects mount and leave all game long: only cards and columns matter here.
      if (!records.some((record) => record.type === "attributes"
        ? (record.target as Element).matches("[data-flex-zone]")
        // The columns themselves changing places moves cards without adding or removing one.
        : (record.target as Element).matches("[data-debug-label='Middle Row']") ||
          [...record.addedNodes, ...record.removedNodes].some(holdsCard))) return;
      schedule();
      window.clearTimeout(settle);
      settle = window.setTimeout(settled, SETTLE_MS);
    });
    arrived.observe(area, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "style"] });

    // The rail can mount after the board, and nothing on the board need change size when it does.
    const mounted = new MutationObserver(() => {
      if (rail ? !rail.isConnected : document.querySelector("[data-flex-zone='actionRail']") !== null) schedule();
    });
    mounted.observe(document.body, { childList: true, subtree: true });
    lookAgainRef.current = schedule;

    resized.observe(area);
    reserve();
    // The rail mounts after the board on a fresh load.
    schedule();
    return () => {
      lookAgainRef.current = () => undefined;
      mounted.disconnect();
      resized.disconnect();
      changed.disconnect();
      arrived.disconnect();
      window.clearTimeout(settle);
      window.cancelAnimationFrame(frame);
      for (const row of rows()) {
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
