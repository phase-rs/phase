import { type RefObject, useLayoutEffect, useRef } from "react";
import type { ExtractState } from "zustand";

import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { DEFAULT_CELL_ALIGN, DEFAULT_LAND_SUPPORT_RATIO, DEFAULT_MIDDLE_ROW_ORDER, usePreferencesStore } from "../../stores/preferencesStore.ts";

/** A control that undoes the zoom of its seat and of a fitted row: shrinking cards to fit must not shrink what a player taps. */
export const KEEP_TAP_SIZE = { zoom: "calc(1 / (var(--seat-zoom, 1) * var(--row-zoom, 1)))" } as const;
/** For controls that also carry `game-scaled-chrome`: the same counter-zoom, keeping the screen scale an inline `zoom` would otherwise replace. */
/** The same for decorations sized by the row's fitted `--deco-scale`. */
export const KEEP_DECO_TAP_SIZE = { zoom: "calc(var(--deco-scale, var(--screen-scale)) / (var(--seat-zoom, 1) * var(--row-zoom, 1)))" } as const;
export const KEEP_SCALED_TAP_SIZE = { zoom: "calc(var(--screen-scale) / (var(--seat-zoom, 1) * var(--row-zoom, 1)))" } as const;

/** Smallest zoom a seat shrinks to; below it the cards are not worth drawing smaller. */
const MIN_SEAT_ZOOM = 0.35;
/** Rows may not overlap, nor cards leave the seat; this is only the layout engine's sub-pixel rounding. */
const ROW_OVERLAP_PX = 0.25;
/** The most a seat gives up to keep a tilted card's corner off another row's card. */
const TILT_SHRINK_FLOOR = 0.85;

/** Whether every card's place in the layout is inside its row and the seat, and no place in one row lies over one of another. A
 *  tilt, an attacker's slide and a card still travelling are left out (index.css, data-seat-fit-probe): they move or grow with
 *  the zoom, so counting them would drive the seat to the smallest zoom without ever fitting. */
function seatFits(content: HTMLElement, countTiltedCorners = false): boolean {
  content.setAttribute("data-seat-fit-probe", "");
  try {
    return placesFit(content, countTiltedCorners);
  } finally {
    content.removeAttribute("data-seat-fit-probe");
  }
}

/** A card inside a scrollport that really overflows is reached by scrolling and does not count. */
function placesFit(content: HTMLElement, countTiltedCorners: boolean): boolean {
  const zoom = Number(content.style.zoom || 1);
  const seat = content.parentElement?.getBoundingClientRect();
  if (!seat) return true;
  const placed: { rect: DOMRect; row: Element | null }[] = [];
  for (const card of content.querySelectorAll<HTMLElement>("[data-permanent-card]")) {
    const rect = card.getBoundingClientRect();
    if (rect.width === 0 || card.parentElement?.closest("[data-permanent-card]")) continue;
    let scroller: Element | null = null;
    for (let node = card.parentElement; node && node !== content && !scroller; node = node.parentElement) {
      const css = getComputedStyle(node);
      if ((css.overflowY === "auto" || css.overflowY === "scroll") && node.scrollHeight > node.clientHeight + 1) scroller = node;
    }
    const row = card.closest("[data-battlefield-row]");
    const rowRect = row?.getBoundingClientRect();
    // Sideways overflow is never scrollable here, so a card must be inside its row either way, with the room beside it that its
    // tilt paints into (its margins).
    const margins = getComputedStyle(card);
    const left = rect.left - (parseFloat(margins.marginLeft) || 0) * zoom;
    const right = rect.right + (parseFloat(margins.marginRight) || 0) * zoom;
    if (rowRect && (left < rowRect.left - 0.5 || right > rowRect.right + 0.5)) return false;
    // Inside an overflowing scrollport the card is reached by scrolling: the scrollport is what has to fit.
    const frame = scroller ? scroller.getBoundingClientRect() : rect;
    if (frame.left < seat.left - ROW_OVERLAP_PX || frame.right > seat.right + ROW_OVERLAP_PX || frame.top < seat.top - ROW_OVERLAP_PX || frame.bottom > seat.bottom + ROW_OVERLAP_PX) return false;
    // Only the visible part of a scrolled card can cover another row's card.
    const visible = scroller
      ? new DOMRect(rect.x, Math.max(rect.top, frame.top), rect.width, Math.max(0, Math.min(rect.bottom, frame.bottom) - Math.max(rect.top, frame.top)))
      : rect;
    // How far the tilted corners reach above and below the card's place.
    const angle = countTiltedCorners ? (Number(card.dataset.tapAngle || 0) * Math.PI) / 180 : 0;
    const reach = Math.max(0, (card.offsetWidth * Math.sin(angle) + card.offsetHeight * (Math.cos(angle) - 1)) / 2) * zoom;
    placed.push({ rect: reach > 0 ? new DOMRect(visible.x, visible.y - reach, visible.width, visible.height + 2 * reach) : visible, row });
  }
  return !placed.some((a, index) => placed.slice(index + 1).some((b) => a.row !== b.row
    && Math.min(a.rect.right, b.rect.right) - Math.max(a.rect.left, b.rect.left) > ROW_OVERLAP_PX
    && Math.min(a.rect.bottom, b.rect.bottom) - Math.max(a.rect.top, b.rect.top) > ROW_OVERLAP_PX));
}

type Preferences = ExtractState<typeof usePreferencesStore>;

/** Only local track inputs. The pane observer handles the actual effect of
 * grid bands and docks; moving a widget alone costs no DOM reads or refits. */
function affectsSeat(content: HTMLElement, next: Preferences, prev: Preferences): boolean {
  // Always-collapse creates a summary even in a previously empty lane.
  if ((next.collapseLands === "on") !== (prev.collapseLands === "on")
    || (next.collapseSupport === "on") !== (prev.collapseSupport === "on")) return true;
  // Tap room can outlive the tapped pose (and its data-tap-angle).
  if ((next.cardSize !== prev.cardSize || next.battlefieldCardDisplay !== prev.battlefieldCardDisplay
    || next.showKeywordStrip !== prev.showKeywordStrip || next.tapRotation !== prev.tapRotation)
    && content.querySelector("[data-permanent-card]")) return true;
  if (next.commandZoneDisplay !== prev.commandZoneDisplay && content.querySelector("[data-command-dock]")) return true;
  const a = next.flexLayout;
  const b = prev.flexLayout;
  const order = a.middleRowOrder ?? DEFAULT_MIDDLE_ROW_ORDER;
  const before = b.middleRowOrder ?? DEFAULT_MIDDLE_ROW_ORDER;
  const tracksChanged = (a.landSupportRatio ?? DEFAULT_LAND_SUPPORT_RATIO) !== (b.landSupportRatio ?? DEFAULT_LAND_SUPPORT_RATIO)
    || order.length !== before.length || (order !== before && order.some((cell, index) => cell !== before[index]));
  const lands = tracksChanged || next.collapseLands !== prev.collapseLands
    || (a.cellAlign?.lands ?? DEFAULT_CELL_ALIGN.lands) !== (b.cellAlign?.lands ?? DEFAULT_CELL_ALIGN.lands);
  const support = tracksChanged || next.collapseSupport !== prev.collapseSupport
    || (a.cellAlign?.support ?? DEFAULT_CELL_ALIGN.support) !== (b.cellAlign?.support ?? DEFAULT_CELL_ALIGN.support);
  if (lands && content.querySelector('[data-battlefield-row="lands"], [data-debug-label="Lands"] [data-zone-summary]')) return true;
  if (support && content.querySelector('[data-battlefield-row="support"], [data-debug-label="Support"] [data-zone-summary]')) return true;
  return (a.scales?.summaryTile ?? 1) !== (b.scales?.summaryTile ?? 1) && content.querySelector("[data-zone-summary]") !== null;
}

/** How long after a change the cards are looked at: the tap and layout springs have stopped by then. */
const SETTLE_MS = 900;

/** The data attributes styles select a seat's insides by; the still copy of a seat keeps these and no other. */
const PAINTED_DATA = /^data-(tap-through|battlefield-row|tap-angle|card-foil|foil-motion|state-|pose|opponent-cards|board-surface|zone-summary)/;
/** Mark copied surfaces without retaining live object IDs or gesture selectors. */
const COPIED_SURFACES = "[data-permanent-card], [data-grouped-ids], [data-object-id], [data-command-dock]";
const PRESS_TARGET = `${COPIED_SURFACES}, a, button, input, select, textarea, [tabindex], [role="button"]`;

interface PressIdentity {
  control: Element;
  object: HTMLElement | null;
  id?: string;
  incarnation?: string;
  group?: string;
  occurrences?: string;
}

/** The picture loses live IDs. Retain their values privately, including for
 * a button inside a card whose DOM node can be reused for another object. */
function pressIdentity(control: Element): PressIdentity {
  const object = control.closest<HTMLElement>(COPIED_SURFACES);
  return {
    control, object,
    id: object?.dataset.objectId ?? object?.dataset.permanentCard,
    incarnation: object?.dataset.objectIncarnation,
    group: object?.dataset.groupedIds,
    occurrences: object?.dataset.groupedOccurrences,
  };
}

/**
 * Shrink a seat that does not fit its pane (many seats on a small screen), and only then: a seat that fits keeps its size.
 * Takes the largest zoom at which it fits.
 *
 * Trying full size again lays the seat out unzoomed for a few frames, behind a still copy of what was on screen, so the trial is
 * never drawn. It happens only when the seat can have gained room: a permanent left it, a pile was regrouped or expanded, a fan
 * closed, the pane or a layout preference changed. Every other change (a tap, a card arriving, any other render) can only make a
 * seat tighter, and then it only ever steps down from where it is.
 */
export function useFitSeatZoom(contentRef: RefObject<HTMLDivElement | null>, enabled: boolean, seatIds: string): void {
  const relaxRef = useRef<() => void>(() => {});
  const idsRef = useRef(seatIds);

  useLayoutEffect(() => {
    const content = contentRef.current;
    if (!content || !enabled) return;
    // The zoom is also published as --seat-zoom, so a control that must keep its size (the compact command launcher) can undo it.
    const setZoom = (zoom: string) => {
      content.style.zoom = zoom;
      if (zoom) content.style.setProperty("--seat-zoom", zoom);
      else content.style.removeProperty("--seat-zoom");
    };
    // The largest zoom at which the seat fits, no larger than `from` ("" is full size).
    const fit = (from = "") => {
      setZoom(from);
      if (seatFits(content, true)) return;
      const top = Number(from || 1);
      // A tilted corner on another row's card is worth a little size, never much: beyond the floor, fit the places alone.
      setZoom(String(Math.min(top, TILT_SHRINK_FLOOR)));
      const corners = seatFits(content, true);
      setZoom(from);
      if (!corners && seatFits(content)) return;
      let low = corners ? Math.min(top, TILT_SHRINK_FLOOR) : MIN_SEAT_ZOOM;
      let high = top;
      for (let step = 0; step < 7; step++) {
        const mid = (low + high) / 2;
        setZoom(String(mid));
        if (seatFits(content, corners)) low = mid;
        else high = mid;
      }
      setZoom(String(low));
    };

    // Keeps what is on screen while the seat is laid out at other sizes: a still copy lies over it. The seat itself still lays out
    // and measures, unpainted and not taking pointers: what is under the finger is not what is shown. Any input ends the trial at
    // once and reaches the real control.
    let cover: HTMLElement | null = null;
    let endTimer = 0;
    // The press that armed the trial waits this long for the rows to settle back before the queued gesture is replayed.
    let settleTimer = 0;
    // Puts the seat back as shown, under the copy.
    const restore = (zoom: string) => {
      cancelAnimationFrame(frame);
      setZoom(zoom);
      content.removeAttribute("data-seat-held");
    };
    // The trial is dropped: the seat is as it was, and is measured again later.
    const abandon = () => {
      release();
      busy = false;
      schedule("relax");
    };
    // Each press of a finger or the mouse is a gesture of its own: what it landed on, and whether it has been let go. The copy
    // stays up until every gesture has ended, so a second touch can neither end the first nor lose its own tap.
    type Gesture = {
      id: number;
      origin: PressIdentity | undefined;
      pressed: Element | null;
      released: boolean;
      rejected?: boolean;
    };
    const gestures = new Set<Gesture>();
    // The gesture each pointer is in, as its events arrive; they are replayed later.
    const current = new Map<number, Gesture>();
    // What has arrived and is still to be replayed, in order.
    const queue: { event: MouseEvent; gesture?: Gesture }[] = [];
    // Whether the rows have settled back and the queued gestures have been replayed.
    let settled = false;
    // Whether an event of ours is on its way to a live control.
    let replaying = false;
    const gestureOf = (event: Event) => {
      const own = current.get((event as PointerEvent).pointerId);
      if (own || event.type.startsWith("pointer")) return own;
      // A click that names no gesture (a mouse event has no pointer id) belongs to one already released, else to the latest press.
      const all = [...current.values()];
      return all.find((gesture) => gesture.released) ?? all.at(-1);
    };
    const end = (gesture: Gesture) => {
      gestures.delete(gesture);
      if (current.get(gesture.id) === gesture) current.delete(gesture.id);
    };
    // One timer ends the copy, and only once the replay has begun: when every gesture is released the click that follows is still
    // to come (a short grace), otherwise a release may have been lost (a long watchdog). Any press or release starts it over.
    const rearm = () => {
      window.clearTimeout(endTimer);
      if (!settled) return;
      if (gestures.size === 0) {
        abandon();
        return;
      }
      const released = [...gestures].every((gesture) => gesture.released);
      endTimer = window.setTimeout(abandon, released ? 100 : SETTLE_MS * 4);
    };
    // Whether what happens at `at` reaches the control that was pressed.
    const reaches = (at: EventTarget | null, pressed: Element) =>
      at instanceof Node && (pressed.closest("[data-permanent-card], a, button, input, select, textarea, [tabindex]") ?? pressed).contains(at);
    // A control whose press ended somewhere else is told so, or its long press would go on counting.
    const cancelOf = ({ id }: Gesture) => new PointerEvent("pointercancel", { bubbles: true, pointerId: id });
    const cancelPress = (gesture: Gesture) => {
      replaying = true;
      gesture.pressed?.dispatchEvent(cancelOf(gesture));
      replaying = false;
    };
    let liveEvents: AbortController | undefined;
    // Tab moves focus to a control that must be the one on screen; an activation key goes to the focused control, likewise.
    const onKey = (event: KeyboardEvent) => {
      if (!cover || !["Enter", " ", "Tab"].includes(event.key)) return;
      if (event.key !== "Tab" && !(event.target instanceof Node && content.contains(event.target))) return;
      restore(cover.dataset.zoom ?? "");
      abandon();
    };
    const release = () => {
      window.removeEventListener("keydown", onKey, true);
      liveEvents?.abort();
      liveEvents = undefined;
      gestures.clear();
      current.clear();
      queue.length = 0;
      settled = false;
      window.clearTimeout(endTimer);
      window.clearTimeout(settleTimer);
      cover?.remove();
      cover = null;
      content.removeAttribute("data-seat-held");
    };
    const hold = () => {
      const seat = content.parentElement;
      if (cover || !seat) return;
      const copy = content.cloneNode(true) as HTMLElement;
      const seatId = seat.dataset.playSurface;
      const { gameSessionGeneration, rewindCount, viewerInteraction, waitingFor } = useGameStore.getState();
      const { activePlayerId, isSpectator } = useMultiplayerStore.getState();
      const origins = new WeakMap<Element, PressIdentity>();
      // The copy is a picture, not a second board: no lookup of a card may find it.
      for (const node of copy.querySelectorAll(COPIED_SURFACES)) node.setAttribute("data-board-surface", "");
      for (const node of [copy, ...copy.querySelectorAll("*")]) {
        for (const { name } of Array.from(node.attributes)) {
          if (name === "id" || (name.startsWith("data-") && !PAINTED_DATA.test(name))) node.removeAttribute(name);
        }
      }
      for (const image of copy.querySelectorAll("img")) image.loading = "eager";
      // Focus belongs to the live controls: nothing in the picture can be tabbed to.
      for (const control of copy.querySelectorAll("a, button, input, select, textarea, [tabindex]")) control.setAttribute("tabindex", "-1");
      const box = content.getBoundingClientRect();
      const outer = seat.getBoundingClientRect();
      cover = document.createElement("div");
      cover.dataset.seatHold = "";
      cover.setAttribute("aria-hidden", "true");
      cover.dataset.zoom = content.style.zoom;
      // The copy takes input only where the seat does: a box that passes it through (the viewer's seat over the hand) still does.
      cover.style.cssText = `position:absolute;display:flex;pointer-events:none;left:${box.left - outer.left - seat.clientLeft}px;`
        + `top:${box.top - outer.top - seat.clientTop}px;width:${box.width}px;height:${box.height}px`;
      if (!copy.hasAttribute("data-tap-through")) copy.style.pointerEvents = "var(--tap-through-events, auto)";
      cover.append(copy);
      seat.append(cover);
      // A clone starts at the top of every scroller.
      const copies = copy.querySelectorAll("*");
      content.querySelectorAll("*").forEach((node, i) => {
        if (node.matches(PRESS_TARGET)) origins.set(copies[i], pressIdentity(node));
        if (node.scrollLeft || node.scrollTop) copies[i].scrollTo(node.scrollLeft, node.scrollTop);
      });
      const stillCurrent = (gesture: Gesture, target: Element | null) => {
        const game = useGameStore.getState();
        const viewer = useMultiplayerStore.getState();
        if (game.gameSessionGeneration !== gameSessionGeneration || game.rewindCount !== rewindCount
          || game.waitingFor !== waitingFor || game.viewerInteraction !== viewerInteraction || game.pendingUndoId !== null
          || viewer.activePlayerId !== activePlayerId || viewer.isSpectator !== isSpectator
          || content.parentElement !== seat || seat.dataset.playSurface !== seatId || !target || !seat.contains(target)) return false;
        const control = target.closest(PRESS_TARGET);
        const origin = gesture.origin;
        // A focus fallback outside the seat is not a seat control. Empty
        // space must stay empty, never promote it to a card click.
        if (!origin) return !control || !content.contains(control);
        if (control !== origin.control || control.closest(COPIED_SURFACES) !== origin.object) return false;
        const data = origin.object?.dataset;
        return (data?.objectId ?? data?.permanentCard) === origin.id
          && data?.objectIncarnation === origin.incarnation && data?.groupedIds === origin.group
          && data?.groupedOccurrences === origin.occurrences;
      };
      content.setAttribute("data-seat-held", "");
      window.addEventListener("keydown", onKey, true);
      const held = cover;
      // A press on the copy restores the seat beneath it. Once the rows have settled back, the whole gesture (press, moves, release,
      // click or context menu) is replayed in order on what is under the finger, so a hold or a touch tooltip behaves as it would
      // on the real control. The copy stays up until the gesture ends, as the browser aims the click at the press's own target.
      let arming = false;
      const replay = (event: MouseEvent, gesture?: Gesture) => {
        // A rejected down invalidates its entire queue, not the other fingers.
        if (!gesture || gesture.rejected || !gestures.has(gesture)) return;
        // The whole picture is out of the hit test, whatever its descendants say about pointer events.
        held.style.display = "none";
        const hit = document.elementFromPoint(event.clientX, event.clientY);
        held.style.display = "flex";
        const under = hit && !held.contains(hit) ? hit : null;
        const pressed = gesture.pressed;
        // A finger stays with what it pressed, and so does the end of any gesture that has nothing else under it.
        const follows = event.type === "pointercancel" || ((event.type === "pointermove" || event.type === "pointerup") && (event as PointerEvent).pointerType === "touch");
        const target = follows ? pressed ?? under : under ?? (event.type === "pointerup" ? pressed : null);
        if (!stillCurrent(gesture, target)) {
          if (pressed) cancelPress(gesture);
          end(gesture);
          rearm();
          return;
        }
        if (event.type === "pointerdown") gesture.pressed = under;
        if (target) {
          if (event.type === "pointerdown") target.closest<HTMLElement>("a, button, input, select, textarea, [tabindex]")?.focus({ preventScroll: true });
          replaying = true;
          target.dispatchEvent(new ("pointerId" in event ? PointerEvent : MouseEvent)(event.type, event));
          replaying = false;
        }
        // What was pressed may have ended the trial itself.
        if (cover !== held) return;
        if (event.type === "pointerup" && pressed && target && !reaches(target, pressed)) cancelPress(gesture);
        if (event.type === "click" || event.type === "contextmenu" || event.type === "pointercancel") end(gesture);
        if (event.type !== "pointermove") rearm();
      };
      const route = (event: Event) => {
        const mouse = event as MouseEvent;
        event.stopPropagation();
        if (event.type !== "pointermove" && event.type !== "pointerup" && event.type !== "pointercancel") event.preventDefault();
        if (event.type === "pointerdown") {
          const id = (event as PointerEvent).pointerId;
          const before = current.get(id);
          // A press whose end was never seen is called off before the next of the same pointer.
          if (before && !before.released && !settled) queue.push({ event: cancelOf(before), gesture: before });
          else if (before) {
            end(before);
            if (!before.released) cancelPress(before);
          }
          let origin: Gesture["origin"];
          for (let node = event.target as Element | null; node && node !== held; node = node.parentElement) {
            origin = origins.get(node);
            if (origin) break;
          }
          const gesture: Gesture = { id, origin, pressed: null, released: false };
          current.set(id, gesture);
          gestures.add(gesture);
          if (!settled && !arming) {
            arming = true;
            restore(held.dataset.zoom ?? "");
            // The rows may have begun to solve for the trial size: give them a moment to settle back.
            settleTimer = window.setTimeout(() => {
              settled = true;
              for (const queued of queue.splice(0)) if (cover === held) replay(queued.event, queued.gesture);
              if (cover === held) rearm();
            }, 50);
          }
        }
        // Whose event it is, and what it says of the gesture, is settled in the order events arrive, replayed yet or not.
        const gesture = gestureOf(event);
        if (gesture && event.type === "pointerup") gesture.released = true;
        if (gesture && (event.type === "click" || event.type === "contextmenu" || event.type === "pointercancel")) current.delete(gesture.id);
        if (settled) replay(mouse, gesture);
        else queue.push({ event: mouse, gesture });
      };
      // A live control can take pointer capture during replay. Intercept
      // its native release *before* its handlers, and validate the click
      // independently: the prompt can change between those two events.
      const onWindowEnd = (event: MouseEvent) => {
        if (replaying || (event.target instanceof Node && held.contains(event.target))) return;
        const gesture = gestureOf(event);
        if (!gesture) return;
        const own = gesture.pressed !== null && reaches(event.target, gesture.pressed);
        if (event.type === "click" && (!own || !gesture.released)) return;
        if (!settled) {
          current.delete(gesture.id);
          queue.push({ event: cancelOf(gesture), gesture });
          return;
        }
        if (own && event.type !== "pointercancel"
          && (gesture.rejected || !stillCurrent(gesture, event.target instanceof Element ? event.target : null))) {
          event.preventDefault();
          event.stopImmediatePropagation();
          if (!gesture.rejected) cancelPress(gesture);
          // A cancelled pointerup alone doesn't suppress a browser click.
          gesture.rejected = true;
        }
        if (own && event.type === "pointerup") gesture.released = true;
        else {
          end(gesture);
          if (!own) cancelPress(gesture);
        }
        rearm();
      };
      liveEvents = new AbortController();
      const options = { capture: true, signal: liveEvents.signal };
      window.addEventListener("pointerup", onWindowEnd, options);
      window.addEventListener("pointercancel", onWindowEnd, options);
      window.addEventListener("click", onWindowEnd, options);
      for (const type of ["pointerdown", "pointermove", "pointerup", "pointercancel", "click", "contextmenu", "mousedown"]) {
        // The compatibility mouse events are dropped; the pointer events carry the gesture.
        held.addEventListener(type, type === "mousedown" ? (event) => event.preventDefault() : route);
      }
    };

    let frame = 0;
    // The rows re-solve over several renders: wait until no card has moved for three frames (a second at most).
    const afterRowsResolve = (then: () => void) => {
      let last = "";
      let still = 0;
      let frames = 60;
      const look = () => {
        const now = Array.from(content.querySelectorAll("[data-permanent-card]"), (card) => {
          const { x, y, width } = card.getBoundingClientRect();
          return `${x},${y},${width}`;
        }).join();
        still = now === last ? still + 1 : 0;
        last = now;
        if (still >= 3 || --frames === 0) then();
        else frame = requestAnimationFrame(look);
      };
      frame = requestAnimationFrame(look);
    };

    let timer = 0;
    let busy = false;
    let wanted: "none" | "tighten" | "relax" = "none";
    // Rows can still be re-solving or cards still sliding when a size is chosen: look again after the spring. A seat that no longer
    // fits steps down from where it is, a few times at most, so it cannot swing back.
    const confirm = (looks = 3) => {
      timer = window.setTimeout(() => {
        if (looks === 0 || seatFits(content)) return;
        fit(content.style.zoom);
        confirm(looks - 1);
      }, SETTLE_MS);
    };
    const done = () => {
      release();
      busy = false;
      if (wanted === "none") confirm();
      else schedule(wanted);
    };
    // Fit from the rows as full size solved them, then once more from the rows as that zoom solved them.
    const fitSettled = () => {
      fit();
      afterRowsResolve(() => {
        if (content.style.zoom) fit();
        done();
      });
    };
    const run = () => {
      const relaxing = wanted === "relax";
      wanted = "none";
      const zoomed = content.style.zoom;
      if (relaxing && zoomed) {
        // A zoomed seat gives its rows different room, so their card sizes are only true for the zoom they were solved at, and a
        // seat that would fit at full size can look as if it did not. Try full size for real.
        busy = true;
        hold();
        setZoom("");
        afterRowsResolve(() => {
          if (seatFits(content, true)) {
            done();
            return;
          }
          setZoom(zoomed);
          afterRowsResolve(fitSettled);
        });
        return;
      }
      if (seatFits(content)) {
        confirm();
        return;
      }
      fit(zoomed);
      // The rows now have other room: measure once more from the sizes they solve for it.
      busy = true;
      afterRowsResolve(() => {
        if (content.style.zoom) fit();
        done();
      });
    };
    const schedule = (kind: "tighten" | "relax") => {
      if (wanted !== "relax") wanted = kind;
      // A fit under way picks the request up when it ends: cutting it off could leave the seat unzoomed.
      if (busy) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(run, SETTLE_MS);
    };

    busy = true;
    setZoom("");
    afterRowsResolve(fitSettled);

    // Expanding or regrouping a pile changes the footprint inside a pane that does not resize and renders nothing here. Cards
    // mounting, tapping or fanning out count: this hook's own zoom writes and hover decorations do not.
    const holdsCard = (node: Node) => node instanceof Element && (node.matches("[data-permanent-card]") || node.querySelector("[data-permanent-card]") !== null);
    const changed = new MutationObserver((records) => {
      let kind: "tighten" | "relax" | null = null;
      for (const record of records) {
        if (record.type === "childList") {
          if ([...record.addedNodes, ...record.removedNodes].some(holdsCard)) kind ??= "tighten";
          continue;
        }
        const now = (record.target as Element).getAttribute(record.attributeName!);
        const regrouped = record.attributeName === "data-expanded-groups" && now !== record.oldValue;
        const fanClosed = record.attributeName === "data-fan-reserve" && Number(now ?? 0) < Number(record.oldValue ?? 0);
        if (regrouped || fanClosed) kind = "relax";
        else kind ??= "tighten";
      }
      if (kind) schedule(kind);
    });
    changed.observe(content, {
      childList: true, subtree: true, attributeOldValue: true,
      attributeFilter: ["data-fan-reserve", "data-tap-angle", "data-expanded-groups"],
    });

    let pane = "";
    let resizeFrame = 0;
    const resized = new ResizeObserver(([entry]) => {
      const size = `${Math.round(entry.contentRect.width)}x${Math.round(entry.contentRect.height)}`;
      const before = pane;
      pane = size;
      if (!before || before === size) return;
      // While resizing only tighten the current fit. A full-size trial
      // belongs behind the still copy once the pane stops changing.
      cancelAnimationFrame(resizeFrame);
      resizeFrame = requestAnimationFrame(() => {
        if (!busy) fit(content.style.zoom);
        schedule("relax");
      });
    });
    if (content.parentElement) resized.observe(content.parentElement);

    const unsubscribe = usePreferencesStore.subscribe((next, previous) => {
      if (affectsSeat(content, next, previous)) schedule("relax");
    });
    relaxRef.current = () => schedule("relax");

    return () => {
      relaxRef.current = () => {};
      changed.disconnect();
      resized.disconnect();
      unsubscribe();
      window.clearTimeout(timer);
      cancelAnimationFrame(frame);
      cancelAnimationFrame(resizeFrame);
      release();
      setZoom("");
    };
  }, [contentRef, enabled]);

  // A permanent that left the seat leaves room behind.
  useLayoutEffect(() => {
    const before = idsRef.current;
    idsRef.current = seatIds;
    const now = new Set(seatIds.split(","));
    if (before.split(",").some((id) => id !== "" && !now.has(id))) relaxRef.current();
  }, [seatIds]);
}
