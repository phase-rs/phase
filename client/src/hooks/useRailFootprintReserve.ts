import { type RefObject, useLayoutEffect, useRef } from "react";
import { flushSync } from "react-dom";
import { useAnimationStore } from "../stores/animationStore.ts";
import type { usePreferencesStore } from "../stores/preferencesStore.ts";
import { railRedraws, railSolversIn } from "./railSolvers.ts";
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
const SWING_MARKERS = ["data-slamming", "data-card-swing-surface", "data-card-lunging"];
const SWING = SWING_MARKERS.map((mark) => `[${mark}]`).join(", ");
const hasFlight = ({ flightVeiledObjectIds, drawVeils }: ReturnType<typeof useAnimationStore.getState>) =>
  flightVeiledObjectIds.size > 0 || drawVeils.size > 0;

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
  // A pile steps by its wrapper, with a CSS transition: it is measured where that ends, and put back where it was.
  const stepping = Array.from(row.querySelectorAll("[data-group-visual]"))
    .flatMap((visual) => visual.getAnimations?.() ?? [])
    .map((animation) => ({ animation, was: animation.currentTime }))
    // One without a position yet cannot be given it back.
    .filter(({ was }) => was !== null);
  try {
    for (const { card, rest } of moving) card.style.setProperty("transform", rest, "important");
    for (const { animation, was } of stepping) animation.currentTime = animation.effect?.getComputedTiming().endTime ?? was;
    return Array.from(cards, painted);
  } finally {
    for (const { card, was } of moving) card.style.transform = was;
    for (const { animation, was } of stepping) animation.currentTime = was;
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

/** The player's settings that change how big the cards in a row are. A change judges every row afresh. */
export const railCardSettings = (p: ReturnType<typeof usePreferencesStore.getState>): string => JSON.stringify([
  p.cardSize, p.battlefieldCardDisplay, p.tapRotation, p.collapseLands, p.collapseSupport, p.showKeywordStrip,
  // The rail's own scale moves the rail, which every look reads anyway.
  { ...p.flexLayout.scales, actionRail: undefined },
]);

/** Takes a row's room away, and returns what gives it back. Within one task, so no frame shows it. */
function takeRoom(row: HTMLElement): () => void {
  const { paddingLeft, paddingRight } = row.style;
  const { railPadded, railCrowded } = row.dataset;
  row.style.paddingLeft = "";
  row.style.paddingRight = "";
  delete row.dataset.railPadded;
  delete row.dataset.railCrowded;
  return () => {
    row.style.paddingLeft = paddingLeft;
    row.style.paddingRight = paddingRight;
    if (railPadded !== undefined) row.dataset.railPadded = railPadded;
    if (railCrowded !== undefined) row.dataset.railCrowded = railCrowded;
  };
}

/** Lets support cards wrap if their width would push the row's end back under the rail. */
function markCrowded(row: HTMLElement) {
  const middle = row.querySelector<HTMLElement>("[data-debug-label='Middle Row']");
  if (middle && middle.scrollWidth > middle.clientWidth + 1) row.dataset.railCrowded = "";
}

/** Sizes the row's cards for the row as it is now, within this task. */
function solve(row: HTMLElement, besideRail: boolean, restoreFirst?: () => void) {
  const sized = railSolversIn(row).map((read) => read(besideRail));
  restoreFirst?.();
  if (sized.length) flushSync(() => sized.forEach((set) => set()));
}

/**
 * How much taller a row can be, or shorter with its cards moved up by as much, and still be answered from the boxes
 * remembered for it. For a frame after a change the row below can be drawn a line's padding short, which makes this row
 * that much taller.
 */
const SAME_HEIGHT_PX = 24;

/** What a row's cards at full size depend on, apart from the settings and its height: its box without room, and what it holds. */
function rowKey(row: HTMLElement, box: DOMRect): { place: string; holds: string } {
  return {
    place: [
      ...[box.left, box.width, box.top].map(Math.round),
      ...Array.from(row.querySelectorAll<HTMLElement>("[data-flex-zone], [data-debug-label='Middle Row'] > *"),
        (column) => `${column.className} ${column.style.flexGrow}`),
      ...Array.from(row.querySelectorAll("[data-expanded-groups]"), (line) => line.getAttribute("data-expanded-groups")),
    ].join(),
    // The objects drawn or standing in a pile. A turned card is not told apart: a tap must not size the row again.
    holds: JSON.stringify([
      Array.from(new Set(Array.from(row.querySelectorAll("[data-object-id]"),
        (part) => `${part.getAttribute("data-object-id") ?? ""} ${part.getAttribute("data-covered-ids") ?? ""}`.split(" "))
        .flat().filter(Boolean))).sort(),
      Array.from(row.querySelectorAll("[data-exile-ghost]"), (card) => card.getAttribute("data-exile-ghost")).sort(),
      row.querySelectorAll("[data-zone-summary]").length,
    ]),
  };
}

/**
 * The scroll positions in and around a row. Reading its box without its room can shorten what scrolls, and the browser
 * then cuts the position, which does not come back by itself.
 */
function keepScroll(row: HTMLElement): () => void {
  const scrollers = () => {
    // Matched by place in this list: what is around the row comes first, as a redrawn row cannot shift it.
    const found: Element[] = [row];
    for (let node = row.parentElement; node; node = node.parentElement) found.push(node);
    found.push(...row.querySelectorAll("[class*='overflow-'], [style*='overflow']"));
    return found;
  };
  const was = scrollers().map((element) => [element.scrollTop, element.scrollLeft]);
  return () => scrollers().forEach((element, index) => {
    const [top, left] = was[index] ?? [0, 0];
    if (top && element.scrollTop !== top) element.scrollTop = top;
    if (left && element.scrollLeft !== left) element.scrollLeft = left;
  });
}

interface Room { side: "paddingLeft" | "paddingRight"; padding: string }

/** The room a row needs for these cards: none while they are clear of the rail at full size. */
function roomNeeded(row: HTMLElement, box: DOMRect, cards: ReturnType<typeof painted>[], footprints: Footprint[]): Room {
  const under = footprints.some((part) => cards.some((card) =>
    card.right > part.left - RAIL_GAP_PX && card.left < part.right && card.top < part.bottom && card.bottom > part.top));
  // Room for every part level with the row, wherever its cards move to: on whichever side of the row that takes less
  // of it (the right, unless the player dragged the rail left).
  const bottom = Math.max(box.bottom, ...cards.map((card) => card.bottom));
  const level = under ? footprints.filter((part) => bottom > part.top && box.top < part.bottom) : [];
  const fromRight = Math.max(0, ...level.map((part) => box.right - part.left + RAIL_GAP_PX));
  const fromLeft = Math.max(0, ...level.map((part) => part.right - box.left + RAIL_GAP_PX));
  const reach = Math.min(fromLeft, fromRight);
  // A zoomed seat (split view) paints its pixels smaller than it lays them out.
  const zoom = row.offsetWidth ? box.width / row.offsetWidth : 1;
  return {
    side: fromLeft < fromRight ? "paddingLeft" : "paddingRight",
    padding: reach > RAIL_GAP_PX ? `${Math.ceil(reach / zoom)}px` : "",
  };
}

/**
 * Pads a row of the viewer's battlefield (`[data-rail-yield]`) whose cards would lie under the
 * action rail, so they lay out beside it. A row whose cards are clear of the rail is left alone.
 *
 * A row is always judged by its cards at full size, the size they have without the room: judged at the smaller size
 * they take beside the rail they would look clear, give the room back, grow and take it again. So before a row makes
 * room it is sized without it and measured within one task, and those boxes are kept. When cards come or go, a row
 * keeps its room and takes more if a card reaches further. It is sized afresh after a quiet moment since the last
 * change in its contents or size, once any combat swing or card flight has ended. A row without room already has its
 * cards at full size. A press, a held seat or a choice on the board puts off the look until it ends.
 */
export function useRailFootprintReserve(areaRef: RefObject<HTMLElement | null>, enabled: boolean, seat: number, laidOut: string,
  cardSettings: string): void {
  const settingsRef = useRef(cardSettings);
  const lookAgainRef = useRef<() => void>(() => undefined);
  useLayoutEffect(() => {
    settingsRef.current = cardSettings;
    lookAgainRef.current();
  }, [laidOut, cardSettings]);
  useLayoutEffect(() => {
    const area = areaRef.current;
    if (!enabled || !area) return;
    const rows = () => area.querySelectorAll<HTMLElement>("[data-rail-yield]");
    let rail: HTMLElement | null = null;
    let frame = 0;
    let refreshAfterMotion = false;
    const inMotion = () => hasFlight(useAnimationStore.getState()) || document.querySelector(SWING) !== null;
    // What each row with room was judged by: its cards at full size.
    const judged = new WeakMap<HTMLElement, {
      place: string; height: number; cards: ReturnType<typeof painted>[];
      holds: string; needsFit?: boolean;
    }>();
    /** The question each row was last found right for. */
    const settled = new WeakMap<HTMLElement, string>();
    const pressed = new Set<number>();
    /** A press on a card must keep its card, and a held seat its picture: nothing is changed until they are over. */
    const busy = () => pressed.size > 0 || area.closest("[data-seat-held]") !== null;
    const pending = new Map<HTMLElement, { layout: string; timer: number }>();
    const forget = (row: HTMLElement) => {
      window.clearTimeout(pending.get(row)?.timer);
      pending.delete(row);
    };
    const hasRested = (row: HTMLElement, layout: string) => {
      const previous = pending.get(row);
      if (previous?.layout === layout) return previous.timer === 0;
      forget(row);
      const next = {
        layout,
        timer: window.setTimeout(() => {
          next.timer = 0;
          schedule();
        }, SETTLE_MS),
      };
      pending.set(row, next);
      return false;
    };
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
      for (const row of pending.keys()) if (!area.contains(row)) forget(row);
      // A press on a card must keep its card and a held seat its picture.
      if (busy()) return;
      const moving = inMotion();
      const seatArea = area.getBoundingClientRect();
      const footprints = rail ? railFootprints(rail, seatArea) : [];
      // From the bottom row up. A row that makes room can grow taller (its support cards wrap), which lifts the rows
      // above it: they are judged where that leaves them.
      for (const row of Array.from(rows()).reverse()) {
        // Nothing the answer depends on has changed since the row was found right as it is: it is not touched, as a
        // look that writes to it has the whole row laid out again.
        const question = asked(row, footprints);
        if (settled.get(row) === question) continue;
        const restoreScroll = keepScroll(row);
        // As on main, a row without room is asked every time: its cards can grow under the rail with all else the same.
        const done = judge(row, footprints, restoreScroll, moving);
        const padded = row.dataset.railPadded !== undefined;
        if (done && padded) settled.set(row, question);
        else settled.delete(row);
        restoreScroll();
      }
      shiftPlate();
      // The plate uses live card boxes even when every padded row kept its fit.
      refreshAfterMotion = moving && area.querySelector("[data-rail-yield][data-rail-padded]") !== null;
    };
    /** What the answer for a row depends on. */
    const asked = (row: HTMLElement, footprints: Footprint[]) => {
      const box = row.getBoundingClientRect();
      const { place, holds } = rowKey(row, box);
      return [
        settingsRef.current, row.style.paddingLeft, row.style.paddingRight, place, Math.round(box.height),
        // A zoomed seat can keep the painted box and still need other padding.
        row.offsetWidth,
        row.querySelectorAll(CARD_SURFACES).length, holds,
        ...footprints.flatMap(Object.values).map(Math.round),
      ].join();
    };
    /**
     * Gives one row the room its cards at full size need from where the rail is now. True when the row was right as
     * it is, so that the same question needs no second look.
     */
    const judge = (row: HTMLElement, footprints: Footprint[], restoreScroll: () => void, moving: boolean) => {
      resized.observe(row);
      const cards = () => {
        const found = row.querySelectorAll(CARD_SURFACES);
        for (const card of found) resized.observe(card);
        return found;
      };
      const held = row.dataset.railPadded !== undefined;
      const give = held ? takeRoom(row) : undefined;
      const box = row.getBoundingClientRect();
      const key = rowKey(row, box);
      give?.();
      const redraws = railRedraws(row);
      const memo = judged.get(row);
      // What is remembered speaks of the row only while it stands where it did, about as tall.
      const standing = held && memo?.place === `${settingsRef.current},${key.place}` && !memo.needsFit
        && Math.abs(box.height - memo.height) <= SAME_HEIGHT_PX ? memo : undefined;
      let due = held && (pending.has(row) || (memo !== undefined && key.holds !== memo.holds));
      if (standing && !due && box.height < standing.height - 1) {
        // Shorter, its cards stand as much higher. If that changes the answer, the row is measured again.
        const rise = box.height - standing.height;
        const raised = standing.cards.map((card) => ({ ...card, top: card.top + rise, bottom: card.bottom + rise }));
        const room = roomNeeded(row, box, raised, footprints);
        if (room.padding && row.style[room.side] === room.padding) {
          standing.cards = raised;
          standing.height = box.height;
        } else {
          due = true;
        }
      }
      // A much shorter fitted row can wait if its cards are clear of the rail as drawn.
      if (!due && redraws && !standing && held && memo?.place === `${settingsRef.current},${key.place}`
        && box.height < memo.height) {
        due = moving || !roomNeeded(row, box, paintedAtRest(row, cards()), footprints).padding;
      }
      const ready = due && hasRested(row, JSON.stringify([
        key.place, key.holds, Math.round(box.height), Math.round(row.getBoundingClientRect().height), row.offsetWidth,
      ]));
      // While a swing or a flight runs, or a card is being chosen on the board, a measure that can wait does.
      const blocked = moving || area.dataset.railWait !== undefined;
      // Mid swing or flight no row in room is measured, moved or not, as that can draw the moving card anew.
      // A fit deferred by motion also waits for any choice to end.
      const paddingOnly = held && (moving || (blocked && memo?.needsFit));
      let extra: Room | undefined;
      if (paddingOnly || (due && (!ready || blocked))) {
        // It cannot wait when a card would reach under more of the rail.
        const reached = [...(standing?.cards ?? []), ...paintedAtRest(row, cards())];
        const room = roomNeeded(row, box, reached, footprints);
        if (!room.padding || Number.parseFloat(room.padding) <= (Number.parseFloat(row.style[room.side]) || 0)) return;
        if (paddingOnly) extra = room;
      }
      // Blocked, the row is only padded from what is known and painted, and stays due.
      const known = !due || blocked ? standing : undefined;
      if (known) {
        let room = roomNeeded(row, box, known.cards, footprints);
        let grew = false;
        if (redraws || due) {
          // What its cards reach now can only ask for more room, and is remembered.
          const reached = [...known.cards, ...paintedAtRest(row, cards())];
          const more = roomNeeded(row, box, reached, footprints);
          grew = more.padding !== ""
            && (more.side !== room.side || Number.parseFloat(more.padding) > (Number.parseFloat(room.padding) || 0));
          if (grew) {
            known.cards = reached;
            room = more;
          }
        }
        const now = Number.parseFloat(row.style[room.side]) || 0;
        const next = Number.parseFloat(room.padding) || 0;
        if (now && next === now) return true;
        if (next && (now || grew)) {
          takeRoom(row);
          place(row, room, known.cards);
          // Keep the full-size boxes when only the rail's reach changed.
          judged.set(row, known);
          return;
        }
        // None, or the other side: judged afresh, as a tap since may have turned the remembered cards.
      } else if (!held && !roomNeeded(row, box, paintedAtRest(row, cards()), footprints).padding) {
        // A row without room has its cards at full size already.
        return true;
      }
      if (extra) {
        // Keep the fitted cards until the motion and any choice have ended.
        row.style[extra.side === "paddingLeft" ? "paddingRight" : "paddingLeft"] = "";
        row.style[extra.side] = extra.padding;
        markCrowded(row);
        if (memo) memo.needsFit = true;
        return;
      }
      forget(row);
      // Solve first, clear after: the layout animation pictures each card at the first change, and must see it
      // where it stands.
      const restore = takeRoom(row);
      solve(row, false, restore);
      takeRoom(row);
      // Measured where the player has scrolled to.
      restoreScroll();
      const full = paintedAtRest(row, cards());
      place(row, roomNeeded(row, row.getBoundingClientRect(), full, footprints), full);
    };
    /** Gives a row without room the room it needs, sizes its cards for that and keeps what it was judged by. */
    const place = (row: HTMLElement, room: Room, full: ReturnType<typeof painted>[]) => {
      if (room.padding) {
        row.style[room.side] = room.padding;
        row.dataset.railPadded = "";
      }
      solve(row, Boolean(room.padding));
      for (const card of row.querySelectorAll(CARD_SURFACES)) resized.observe(card);
      if (!room.padding) {
        judged.delete(row);
        return;
      }
      markCrowded(row);
      const give = takeRoom(row);
      const box = row.getBoundingClientRect();
      const key = rowKey(row, box);
      give();
      judged.set(row, {
        place: `${settingsRef.current},${key.place}`, height: box.height, cards: full, holds: key.holds,
      });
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
      const box = plate.getBoundingClientRect();
      // Only a row that made room can have moved a card under the plate.
      // Negative where the room was made on the left.
      const shift = Array.from(rows(), (row) => {
        if (row.dataset.railPadded === undefined) return 0;
        const { top, bottom } = row.getBoundingClientRect();
        if (box.bottom <= top || box.top >= bottom) return 0;
        return ((Number.parseFloat(row.style.paddingRight) || 0) - (Number.parseFloat(row.style.paddingLeft) || 0)) / 2;
      }).reduce((most, next) => (Math.abs(next) > Math.abs(most) ? next : most), 0);
      if (shift === 0) return;
      // The phase chips hang outside the anchor's own box, so each thing it draws is asked.
      const drawn = () => Array.from(plate.querySelectorAll("*"), (part) => part.getBoundingClientRect())
        .filter((rect) => rect.width && rect.height);
      const cards = Array.from(area.querySelectorAll("[data-rail-yield] [data-permanent-card]"), (card) => card.getBoundingClientRect());
      const under = () => drawn().flatMap((part) => cards
        .filter((card) => card.left < part.right && card.right > part.left && card.top < part.bottom && card.bottom > part.top)
        .map((card) => card.bottom - part.top));
      if (under().length === 0) return;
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
        ? (record.attributeName !== "class" && record.attributeName !== "style")
          || (record.target as Element).matches("[data-flex-zone]")
        // The columns themselves changing places moves cards without adding or removing one.
        : (record.target as Element).matches("[data-debug-label='Middle Row']") ||
          [...record.addedNodes, ...record.removedNodes].some(holdsCard))) return;
      schedule();
      window.clearTimeout(settle);
      settle = window.setTimeout(schedule, SETTLE_MS);
    });
    arrived.observe(area, {
      childList: true, subtree: true, attributes: true,
      attributeFilter: ["class", "style", "data-seat-held", "data-rail-wait", "data-object-id",
        "data-covered-ids", "data-exile-ghost", "data-expanded-groups"],
    });
    const press = (event: PointerEvent) => {
      // A first finger down means no other is: forget any whose lifting never arrived.
      if (event.isPrimary) pressed.clear();
      pressed.add(event.pointerId);
    };
    const lift = (event: PointerEvent) => {
      if (pressed.delete(event.pointerId) && !pressed.size) schedule();
    };
    const clearPresses = () => {
      pressed.clear();
      schedule();
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") clearPresses();
    };
    window.addEventListener("blur", clearPresses);
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("pointerdown", press, true);
    window.addEventListener("pointerup", lift, true);
    window.addEventListener("pointercancel", lift, true);

    // A padded row can need a deferred fit or a fresh plate position when motion ends.
    const refreshWhenStill = () => {
      if (refreshAfterMotion && !inMotion()) schedule();
    };
    // The rail can mount after the board, and nothing on the board need change size when it does.
    const mounted = new MutationObserver((records) => {
      if (rail ? !rail.isConnected : document.querySelector("[data-flex-zone='actionRail']") !== null) schedule();
      if (refreshAfterMotion && records.some((record) => record.type === "attributes" || Array.from(record.removedNodes).some((node) =>
        node instanceof Element && (node.matches(SWING) || node.querySelector(SWING) !== null)))) refreshWhenStill();
    });
    mounted.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: SWING_MARKERS });
    const unsubscribeFlight = useAnimationStore.subscribe((next, previous) => {
      if (hasFlight(previous) && !hasFlight(next)) refreshWhenStill();
    });
    lookAgainRef.current = schedule;

    resized.observe(area);
    // Never from here: the cards are sized with `flushSync`, which React refuses inside an effect.
    schedule();
    return () => {
      lookAgainRef.current = () => undefined;
      mounted.disconnect();
      unsubscribeFlight();
      window.removeEventListener("blur", clearPresses);
      document.removeEventListener("visibilitychange", onVisibility);
      resized.disconnect();
      changed.disconnect();
      arrived.disconnect();
      window.removeEventListener("pointerdown", press, true);
      window.removeEventListener("pointerup", lift, true);
      window.removeEventListener("pointercancel", lift, true);
      window.clearTimeout(settle);
      for (const row of pending.keys()) forget(row);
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
