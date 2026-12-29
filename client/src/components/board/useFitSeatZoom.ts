import { type RefObject, useLayoutEffect, useRef } from "react";

import { ARRIVING_ATTRIBUTE } from "../../animation/tileShape.ts";

import {
  COPIED_SURFACES, isPressCancel, markPictured, markSeatReplay, onConsumedEnd, PRESS_TARGET, pressIdentity, pressPath, rebuiltControlKey, seatReplayOf,
  type PressIdentity, seatAuthority, type SeatActivationTracker, sendPressCancel, trackSeatActivations, uniqueRelease, trackPictureAuthority,
} from "./seatActivation.ts";
import { carryControlGlow } from "../../animation/controlGlow.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { screenScale } from "../../utils/screenScale.ts";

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
/** The least room a row that is folded to one front card may be left with. */
const FOLDED_ROW_PX = 24;
/** What a row keeps free on touch for its regroup control: a 44px header and a row gap. */
export const REGROUP_RESERVE_PX = 56;

/** The rows folded to one front card. A row that scrolls instead holds its cards at their own size. */
const foldedRows = (content: HTMLElement) =>
  Array.from(content.querySelectorAll<HTMLElement>('[data-pile-layout]:not([data-pile-layout="scroll"])')).filter((row) => row.parentElement);

/** The part of a folded row's height that its regroup control takes, as FittedCreatures reserves it (BattlefieldRow). */
const regroupReserve = (row: HTMLElement) =>
  row.hasAttribute("data-regroup") && matchMedia("(pointer: coarse)").matches ? REGROUP_RESERVE_PX : 0;

/**
 * Gives every folded row the height it will have at the zoom being tried, as FittedCreatures measures it (BattlefieldRow). It keeps the
 * height of its last render until it renders again, and its front card takes its size from that: judged like that, the card would say
 * something about the last zoom and nothing about this one. Returns what puts the heights back.
 */
function resizeFoldedRows(content: HTMLElement): () => void {
  const rows = foldedRows(content).map((row) => ({ row, before: row.style.height }));
  const heights = rows.map(({ row }) => {
    const cell = row.parentElement!;
    const css = getComputedStyle(cell);
    let zoom = 1;
    for (let node: Element | null = cell; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
    // Above 1080p a row of the split view also spends the gap to the next one.
    const gap = screenScale() > 1 && cell.parentElement && cell.closest("[data-split-seats]") ? parseFloat(getComputedStyle(cell.parentElement).rowGap) || 0 : 0;
    return Math.max(0, (cell.clientHeight - (parseFloat(css.paddingTop) || 0) - (parseFloat(css.paddingBottom) || 0) + gap) * zoom - regroupReserve(row));
  });
  // A row that already has its height is left alone: the board's style observers need not hear of a look that changes nothing.
  const outdated = rows.map(({ row, before }, i) => ({ row, before, height: heights[i] })).filter(({ before, height }) => !(Math.abs(parseFloat(before) - height) < 0.1));
  for (const { row, height } of outdated) row.style.height = `${height}px`;
  return () => { for (const { row, before } of outdated) row.style.height = before; };
}

/** Whether every folded row has room for its front card. One that shows its button alone has no card to make room for. */
const foldedRowsHaveRoom = (content: HTMLElement) =>
  foldedRows(content).every((row) => !row.querySelector("[data-permanent-card]") || row.parentElement!.getBoundingClientRect().height - regroupReserve(row) >= FOLDED_ROW_PX);

/** How long a press on the still copy waits for the rows to settle back, at least and at most. In between it goes on once no card moves. */
const PRESS_WAIT_MS = 50;
const PRESS_WAIT_MAX_MS = 400;

/** Whether every card's place in the layout is inside its row and the seat, and no place in one row lies over one of another. A
 *  tilt, an attacker's slide and a card still travelling are left out (index.css, data-seat-fit-probe): they move or grow with
 *  the zoom, so counting them would drive the seat to the smallest zoom without ever fitting. */
function seatFits(content: HTMLElement, countTiltedCorners = false): boolean {
  content.setAttribute("data-seat-fit-probe", "");
  const restoreFoldedRows = resizeFoldedRows(content);
  try {
    return placesFit(content, countTiltedCorners);
  } finally {
    restoreFoldedRows();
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
    // A folded row's front card is held by the seat, not by its row: by how many pixels it sticks out of the row depends on where the
    // row last put its button, and no zoom changes that for good.
    const bounds = card.closest('[data-pile-layout]:not([data-pile-layout="scroll"])') ? seat : rowRect;
    if (bounds && (left < bounds.left - 0.5 || right > bounds.right + 0.5)) return false;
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

/** Layout preferences: changing one can give a seat its size back. */
const layoutPreferences = () => {
  const p = usePreferencesStore.getState();
  return [p.cardSize, p.battlefieldCardDisplay, p.tapRotation, p.collapseLands, p.collapseSupport, p.showKeywordStrip,
    JSON.stringify(p.flexLayout)].join("|");
};

/** How long after a change the cards are looked at: the tap and layout springs have stopped by then. */
const SETTLE_MS = 900;

/** What a still picture with waiting presses lets the others do with them. `made` numbers every event on any picture, in order. */
interface WaitingPicture {
  /** Its finished clicks that can go out now and whose last event is no later than `finishedBy`. */
  ready(finishedBy: number): ReadonlySet<object>;
  /** The number of the oldest event of those clicks that still waits. */
  oldest(clicks: ReadonlySet<object>): number | undefined;
  /** Sends that event on to the live seat. */
  send(clicks: ReadonlySet<object>): void;
}
const waitingPictures = new Set<WaitingPicture>();
let eventsMade = 0;

/**
 * The finished clicks that wait on any seat's picture and whose controls are back, to be sent on one event at a time in the order
 * the player made them, up to `before`. Everything that ends a wait goes through here: a key, a press elsewhere, and a seat that
 * sends its own presses on and lets what is older than each of them go first. Which clicks go is settled at the start, so that
 * nothing a handler does in between can push into a click under way. One whose control is not back stays queued.
 */
function finishedClicks(finishedBy = Infinity): (before?: number) => void {
  const going = Array.from(waitingPictures, (picture) => ({ picture, clicks: picture.ready(finishedBy) }));
  return (before = Infinity) => {
    for (;;) {
      let next: { picture: WaitingPicture; clicks: ReadonlySet<object>; made: number } | undefined;
      for (const { picture, clicks } of going) {
        const made = picture.oldest(clicks);
        if (made !== undefined && made < before && (!next || made < next.made)) next = { picture, clicks, made };
      }
      if (!next) return;
      next.picture.send(next.clicks);
    }
  };
}

/** Paint data kept by the still copy. Style card and control identities via classes instead. */
const PAINTED_DATA = /^data-(tap-through|battlefield-row|tap-angle|card-foil|foil-motion|state-|pose|opponent-cards|player-cards|board-surface|zone-summary|split-summary|swing-original|(?:keyword-min-cells|status-fit|status-display)$)/;

/**
 * Shrink a seat that does not fit its pane (many seats on a small screen), and only then: a seat that fits keeps its size.
 * Takes the largest zoom at which it fits.
 *
 * Trying full size again lays the seat out unzoomed for a few frames, behind a still copy of what was on screen, so the trial is
 * never drawn. It happens only when the seat can have gained room: a permanent left it, a pile was regrouped or expanded, a fan
 * closed, the pane or a layout preference changed, or the game reached a quiet point (`quietAt` changed: a turn began or combat
 * ended). Every other change (a tap, a card arriving, any other render) can only make a seat tighter, and then it only ever steps
 * down from where it is.
 */
export function useFitSeatZoom(contentRef: RefObject<HTMLDivElement | null>, enabled: boolean, seatIds: string, quietAt = ""): void {
  const relaxRef = useRef<() => void>(() => {});
  const idsRef = useRef(seatIds);
  const guardRef = useRef<{ content: HTMLElement; activations: SeatActivationTracker } | null>(null);

  // The guard belongs to the mounted content, not to a fitting trial: switching
  // fitting off must not cancel a press the player is still holding. The content
  // can mount after the hook (a seat that renders nothing yet), so look each commit.
  useLayoutEffect(() => {
    const content = contentRef.current;
    if (guardRef.current?.content === content) return;
    guardRef.current?.activations.dispose();
    guardRef.current = content ? { content, activations: trackSeatActivations(content) } : null;
  });
  useLayoutEffect(() => () => {
    guardRef.current?.activations.dispose();
    guardRef.current = null;
  }, []);

  useLayoutEffect(() => {
    const content = contentRef.current;
    const guard = guardRef.current;
    if (!content || guard?.content !== content || !enabled) return;
    const { activations } = guard;
    // The zoom is also published as --seat-zoom, so a control that must keep its size (the compact command launcher) can undo it.
    const setZoom = (zoom: string) => {
      content.style.zoom = zoom;
      if (zoom) content.style.setProperty("--seat-zoom", zoom);
      else content.style.removeProperty("--seat-zoom");
    };
    const fits = (countTiltedCorners = false) => {
      if (!seatFits(content, countTiltedCorners)) return false;
      if (foldedRowsHaveRoom(content)) return true;
      // Where even the smallest zoom leaves a folded row too little room, the seat fits without it.
      const { zoom } = content.style;
      setZoom(String(MIN_SEAT_ZOOM));
      const isAttainable = foldedRowsHaveRoom(content);
      setZoom(zoom);
      return !isAttainable;
    };
    // The largest zoom at which the seat fits, no larger than `from` ("" is full size).
    const fit = (from = "") => {
      setZoom(from);
      if (fits(true)) return;
      const top = Number(from || 1);
      // A tilted corner on another row's card is worth a little size, never much: beyond the floor, fit the places alone.
      setZoom(String(Math.min(top, TILT_SHRINK_FLOOR)));
      const corners = fits(true);
      setZoom(from);
      if (!corners && fits()) return;
      let low = corners ? Math.min(top, TILT_SHRINK_FLOOR) : MIN_SEAT_ZOOM;
      let high = top;
      for (let step = 0; step < 7; step++) {
        const mid = (low + high) / 2;
        setZoom(String(mid));
        if (fits(corners)) low = mid;
        else high = mid;
      }
      setZoom(String(low));
    };

    // Keeps what is on screen while the seat is laid out at other sizes: a still copy lies over it. The seat itself still lays out
    // and measures, unpainted and not taking pointers: what is under the finger is not what is shown. Any input ends the trial at
    // once and reaches the real control.
    let cover: HTMLElement | null = null;
    let endTimer = 0;
    // The press that armed the trial waits for the rows to settle back before the queued gesture is replayed.
    let settleTimer = 0;
    let settleFrame = 0;
    // Whether it has waited the least it must, so that only moving cards still hold it up.
    let due = false;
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
      /** The pictured control it pressed. */
      origin: PressIdentity | undefined;
      /** The live control it goes to, once it is replayed: `origin`, or the one that took its place. */
      goesTo: PressIdentity | undefined;
      /** The decision the picture stood on when it was pressed. */
      decision: string | null;
      /** Whether its click or context menu has arrived, so that nothing more of it is to come. */
      finished: boolean;
      pressed: Element | null;
      path: Element[];
      pointerType: string;
      isPrimary: boolean;
      button: number;
      released: boolean;
    };
    const gestures = new Set<Gesture>();
    // The gesture each pointer is in, as its events arrive; they are replayed later.
    const current = new Map<number, Gesture>();
    // What has arrived and is still to be replayed, in order.
    const queue: { event: MouseEvent; gesture?: Gesture; madeAt: number; made: number }[] = [];
    const enqueue = (event: MouseEvent, gesture: Gesture | undefined, madeAt = performance.now()) => {
      queue.push({ event, gesture, madeAt, made: eventsMade++ });
    };
    let waiting: WaitingPicture | undefined;
    // Whether the rows have settled back and the queued gestures have been replayed.
    let settled = false;
    // Ignore only the event we forward. A handler can synchronously
    // start a distinct press with the same pointer ID in another seat.
    let replaying: MouseEvent | null = null;
    let cancelling = false;
    const origins = new WeakMap<Element, PressIdentity>();
    // How the picture shows each control, and how many it shows that way.
    const keys = new Map<PressIdentity, string>();
    const keyCounts = new Map<string, number>();
    const pictureOrigin = (event: Event) => {
      for (let node = event.target as Element | null; node && node !== cover; node = node.parentElement) {
        const origin = origins.get(node);
        if (origin) return origin;
      }
    };
    const gestureOf = (event: Event) => {
      if (event.type === "click" && !("pointerId" in event)) {
        const origin = pictureOrigin(event);
        return uniqueRelease([...current.values()].filter((gesture) => gesture.origin === origin)) ?? undefined;
      }
      if (event.type === "contextmenu" && !("pointerId" in event) && current.size === 1) return current.values().next().value;
      return current.get((event as PointerEvent).pointerId ?? 0);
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
    const reaches = (at: EventTarget | null, pressed: Element) => at instanceof Node && pressed.contains(at);
    // A control whose press ended somewhere else is told so, or its long press would go on counting.
    const cancelOf = ({ id, pointerType, isPrimary, button }: Gesture) =>
      new PointerEvent("pointercancel", { bubbles: true, pointerId: id, pointerType, isPrimary, button });
    const cancelPress = (gesture: Gesture, end?: PointerEvent) => {
      cancelling = true;
      try {
        if (!activations.cancel(gesture.id, end) && gesture.pressed) {
          sendPressCancel(gesture.path, {
            pointerId: gesture.id,
            pointerType: gesture.pointerType,
            isPrimary: gesture.isPrimary,
            button: gesture.button,
          });
        }
      } finally {
        cancelling = false;
      }
    };
    let liveEvents: AbortController | undefined;
    // Tab moves focus to a control that must be the one on screen; an activation key goes to the focused control, likewise.
    const onKey = (event: KeyboardEvent) => {
      finishedClicks()();
      if (!cover || !["Enter", " ", "Tab"].includes(event.key)) return;
      if (event.key !== "Tab" && !(event.target instanceof Node && content.contains(event.target))) return;
      restore(cover.dataset.zoom ?? "");
      abandon();
    };
    let untrackAuthority = () => {};
    const release = () => {
      window.removeEventListener("keydown", onKey, true);
      liveEvents?.abort();
      liveEvents = undefined;
      // The picture owns the queue, not the lifetime of a native capture.
      if (cover) activations.cancelStale();
      untrackAuthority();
      gestures.clear();
      current.clear();
      queue.length = 0;
      keys.clear();
      keyCounts.clear();
      if (waiting) waitingPictures.delete(waiting);
      waiting = undefined;
      settled = false;
      window.clearTimeout(endTimer);
      window.clearTimeout(settleTimer);
      cancelAnimationFrame(settleFrame);
      cover?.remove();
      cover = null;
      content.removeAttribute("data-seat-held");
    };
    const hold = () => {
      const seat = content.parentElement;
      if (cover || !seat) return;
      const copy = content.cloneNode(true) as HTMLElement;
      const stillCurrent = seatAuthority(content, seat);
      untrackAuthority = trackPictureAuthority(stillCurrent);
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
      markPictured(copy, content);
      content.querySelectorAll("*").forEach((node, i) => {
        markPictured(copies[i], node);
        carryControlGlow(node, copies[i]);
        if (node.matches(PRESS_TARGET)) {
          const origin = pressIdentity(node);
          origins.set(copies[i], origin);
          const key = rebuiltControlKey(node);
          if (key !== undefined) {
            keys.set(origin, key);
            keyCounts.set(key, (keyCounts.get(key) ?? 0) + 1);
          }
        }
        if (node.scrollLeft || node.scrollTop) copies[i].scrollTo(node.scrollLeft, node.scrollTop);
      });
      content.setAttribute("data-seat-held", "");
      window.addEventListener("keydown", onKey, true);
      const held = cover;
      // A press on the copy restores the seat beneath it. Once the rows have settled back, the whole gesture (press, moves, release,
      // click or context menu) is replayed in order on what is under the finger, so a hold or a touch tooltip behaves as it would
      // on the real control. The copy stays up until the gesture ends, as the browser aims the click at the press's own target.
      let arming = false;
      // A row that folds for the trial and spreads out again builds its cards anew. A press for such a control goes to the one
      // that took its place, if the board is on the decision it was made on and there is exactly one. `replay` then checks, as for
      // any press, that it is the one under the finger. Each press is judged alone: an outdated one keeps its old control.
      const liveControl = ({ origin, decision }: Gesture) => {
        const key = origin && keys.get(origin);
        if (!origin || origin.control.isConnected || !key || keyCounts.get(key) !== 1 || decision !== stillCurrent.decision()) return origin;
        const same = Array.from(content.querySelectorAll(PRESS_TARGET)).filter((control) => rebuiltControlKey(control) === key);
        return same.length === 1 ? pressIdentity(same[0]) : origin;
      };
      const liveUnder = (event: MouseEvent) => {
        // The whole picture is out of the hit test, whatever its descendants say about pointer events.
        held.style.display = "none";
        const hit = document.elementFromPoint(event.clientX, event.clientY);
        held.style.display = "flex";
        return hit && !held.contains(hit) ? hit : null;
      };
      const replay = (event: MouseEvent, gesture: Gesture | undefined, madeAt: number, hasMore = false) => {
        // A rejected down invalidates its entire queue, not the other fingers.
        if (!gesture) return;
        if (!gestures.has(gesture)) {
          if (gesture.pressed && (event.type === "pointerup" || event.type === "pointercancel")) {
            activations.finishRejected(event as PointerEvent);
          }
          return;
        }
        if (event.type === "pointerdown") gesture.goesTo = liveControl(gesture);
        const under = liveUnder(event);
        const pressed = gesture.pressed;
        // A drag continues on its owner across other controls. Activation
        // still requires the hit at click time to match the initial press.
        const follows = event.type === "pointercancel" || event.type === "pointermove" || event.type === "pointerup";
        const follow = gesture.path[0];
        const target = follows
          ? (pressed && follow && follow.isConnected && pressed.contains(follow) ? follow : pressed ?? under)
          : under;
        if (!stillCurrent(gesture.goesTo, target)) {
          if (pressed && event.type !== "click") {
            cancelPress(gesture, event.type === "pointerup" || event.type === "pointercancel" ? event as PointerEvent : undefined);
          }
          end(gesture);
          rearm();
          return;
        }
        if (event.type === "pointerdown") {
          const pressed = gesture.goesTo?.control ?? under;
          gesture.pressed = pressed;
          gesture.path = target ? pressPath(target) : [];
        }
        if (target) {
          if (event.type === "pointerdown") {
            target.closest<HTMLElement>("a, button, input, select, textarea, [tabindex]")?.focus({ preventScroll: true });
            if (!gestures.has(gesture)) return;
          }
          replaying = new ("pointerId" in event ? PointerEvent : MouseEvent)(event.type, event);
          markSeatReplay(replaying, event, madeAt);
          target.dispatchEvent(replaying);
          replaying = null;
        }
        // What was pressed may have ended the trial itself.
        if (cover !== held) return;
        // A context menu can come before the lift, which may be waiting behind it.
        if (event.type === "click" || (event.type === "contextmenu" && !hasMore) || event.type === "pointercancel") end(gesture);
        if (event.type !== "pointermove") rearm();
      };
      // The rows may still be on their way back: a click whose control is not there yet, or not under the finger, stays queued.
      waiting = {
        ready: (finishedBy) => new Set(settled || !due ? [] : [...gestures].filter((gesture) => gesture.finished && gesture.released
          && queue.every((entry) => entry.gesture !== gesture || (entry.made <= finishedBy && (entry.event.type === "pointermove"
            || stillCurrent(liveControl(gesture), liveUnder(entry.event))))))),
        oldest: (clicks) => queue.find(({ gesture }) => gesture && clicks.has(gesture))?.made,
        send(clicks) {
          const [{ event, gesture, madeAt }] = queue.splice(queue.findIndex((entry) => entry.gesture && clicks.has(entry.gesture)), 1);
          replay(event, gesture, madeAt, queue.some((entry) => entry.gesture === gesture));
        },
      };
      waitingPictures.add(waiting);
      const route = (event: Event) => {
        const mouse = event as MouseEvent;
        event.stopPropagation();
        if (event.type !== "pointermove" && event.type !== "pointerup" && event.type !== "pointercancel") event.preventDefault();
        if (event.type === "pointerdown") {
          const id = (event as PointerEvent).pointerId ?? 0;
          const before = current.get(id);
          // A press whose end was never seen is called off before the next of the same pointer.
          if (before && !before.released && !settled) enqueue(cancelOf(before), before);
          else if (before) {
            end(before);
            if (!before.released) cancelPress(before);
          }
          const pointer = event as PointerEvent;
          const gesture: Gesture = {
            id,
            origin: pictureOrigin(event),
            goesTo: undefined,
            decision: stillCurrent.decision(),
            finished: false,
            pressed: null,
            path: [],
            pointerType: pointer.pointerType ?? "",
            isPrimary: pointer.isPrimary ?? false,
            button: pointer.button ?? 0,
            released: false,
          };
          current.set(id, gesture);
          gestures.add(gesture);
          if (!settled && !arming) {
            arming = true;
            restore(held.dataset.zoom ?? "");
            // The rows may have begun to solve for the trial size, or have folded for it: give them time to settle back.
            afterRowsReturn(() => {
              settled = true;
              const all = queue.splice(0);
              // Another seat may still be moving, with an older click.
              const sendOlder = finishedClicks(all.at(-1)?.made);
              all.forEach(({ event, gesture, madeAt, made }, index) => {
                if (cover === held) sendOlder(made);
                replay(event, gesture, madeAt, all.slice(index + 1).some((entry) => entry.gesture === gesture));
              });
              if (cover === held) rearm();
            });
          }
        }
        // Whose event it is, and what it says of the gesture, is settled in the order events arrive, replayed yet or not.
        const gesture = gestureOf(event);
        // A press that started on the live seat has no gesture here; its
        // release still ends the guard's press without replaying anything.
        if (!gesture && (event.type === "pointerup" || event.type === "pointercancel")) {
          activations.finish(event as PointerEvent);
        }
        if (gesture && event.type === "pointerup") {
          gesture.released = true;
          if (gesture.finished) current.delete(gesture.id);
        }
        if (gesture && (event.type === "click" || event.type === "contextmenu" || event.type === "pointercancel")) {
          if (event.type !== "contextmenu" || gesture.released || settled) current.delete(gesture.id);
          gesture.finished = event.type !== "pointercancel";
        }
        const madeAt = performance.now();
        if (settled) replay(mouse, gesture, madeAt);
        // A move that belongs to no press is never passed on.
        else if (gesture) enqueue(mouse, gesture, madeAt);
      };
      // Only account for the picture's remaining fingers here. The live
      // activation guard owns authority even after this listener is gone.
      const onEnd = (event: MouseEvent, consumed = false) => {
        if (cancelling || event === replaying || (event.target instanceof Node && held.contains(event.target))) return;
        if (isPressCancel(event)) consumed = true;
        const gesture = gestureOf(event);
        if (!gesture) return;
        const own = gesture.pressed !== null
          && (reaches(event.target, gesture.pressed)
            || (event.type === "pointerup"
              && activations.capturedByOwner(gesture.id, event.target instanceof Element ? event.target : null)));
        if (!settled) {
          if (consumed) {
            end(gesture);
            rearm();
            return;
          }
          current.delete(gesture.id);
          enqueue(cancelOf(gesture), gesture);
          return;
        }
        if (own && event.type === "pointerup" && !consumed) gesture.released = true;
        else {
          end(gesture);
          if (!consumed && !own) cancelPress(gesture);
        }
        rearm();
      };
      liveEvents = new AbortController();
      const options = { signal: liveEvents.signal };
      onConsumedEnd((event) => onEnd(event, true), liveEvents.signal);
      // Pointer IDs are reused across seats. A new down outside this
      // picture supersedes even a completed click waiting in its queue:
      // replaying the old down would steal the newer live capture.
      window.addEventListener("pointerdown", (event) => {
        if (event === replaying || (event.target instanceof Node && held.contains(event.target))) return;
        const id = event.pointerId ?? 0;
        // A click that was finished before this press still counts; replayed after it, it could take the pointer from it.
        // What another seat passes on is not a new press: its own clicks are waiting there in order. And a second
        // press on another picture waits there behind the first, so a picture with no click ready to go leaves both alone.
        const onPicture = event.target instanceof Element && event.target.closest("[data-seat-hold]");
        if (!seatReplayOf(event) && (!onPicture || waiting?.ready(Infinity).size)) finishedClicks()();
        if (cover !== held) return;
        const before = gestures.size;
        for (const gesture of gestures) if (gesture.id === id) end(gesture);
        if (gestures.size !== before) rearm();
      }, { ...options, capture: true });
      // Another seat's picture stops a lift's propagation at its own element.
      // Hear lifts that land in any picture in capture. Events outside pictures
      // reach the bubble listener unless the guard consumed them, and then
      // onConsumedEnd tells the picture.
      const captureEnd = (event: MouseEvent) => {
        if (event.target instanceof Element && event.target.closest("[data-seat-hold]")) {
          activations.claim(event as PointerEvent);
          onEnd(event);
        }
      };
      window.addEventListener("pointerup", captureEnd, { ...options, capture: true });
      window.addEventListener("pointercancel", captureEnd, { ...options, capture: true });
      window.addEventListener("pointerup", onEnd, options);
      window.addEventListener("pointercancel", onEnd, options);
      for (const type of ["pointerdown", "pointermove", "pointerup", "pointercancel", "click", "contextmenu", "mousedown"]) {
        // The compatibility mouse events are dropped; the pointer events carry the gesture.
        held.addEventListener(type, type === "mousedown" ? (event) => event.preventDefault() : route);
      }
    };

    let frame = 0;
    const cardPlaces = () => Array.from(content.querySelectorAll("[data-permanent-card]"), (card) => {
      const { x, y, width, height } = card.getBoundingClientRect();
      return `${x},${y},${width},${height}`;
    }).join();
    // For a waiting press: goes on once no card has moved, changed size or been built anew for two frames, within the two limits.
    const afterRowsReturn = (then: () => void) => {
      const pressedAt = performance.now();
      const findCards = () => Array.from(content.querySelectorAll("[data-permanent-card]"));
      let last = cardPlaces();
      let lastCards = findCards();
      let still = 0;
      due = false;
      /** Whether nothing has changed since the last look. */
      const look = () => {
        const cards = findCards();
        const now = cardPlaces();
        const isSame = now === last && cards.length === lastCards.length && cards.every((card, i) => card === lastCards[i]);
        last = now;
        lastCards = cards;
        return isSame;
      };
      const go = () => {
        window.clearTimeout(settleTimer);
        cancelAnimationFrame(settleFrame);
        then();
      };
      const onFrame = () => {
        still = look() ? still + 1 : 0;
        if (due && still >= 2) go();
        else settleFrame = requestAnimationFrame(onFrame);
      };
      settleFrame = requestAnimationFrame(onFrame);
      settleTimer = window.setTimeout(() => {
        // Only frames count as still, but a move since the last one starts the count over.
        if (!look()) still = 0;
        // A throttled tab can fire this timer late.
        const left = PRESS_WAIT_MAX_MS - (performance.now() - pressedAt);
        due = true;
        if (still >= 2 || left <= 0) return go();
        settleTimer = window.setTimeout(go, left);
      }, PRESS_WAIT_MS);
    };
    // The rows re-solve over several renders: wait until no card has moved for three frames (a second at most).
    const afterRowsResolve = (then: () => void) => {
      let last = "";
      let still = 0;
      let frames = 60;
      const look = () => {
        const now = cardPlaces();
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
        if (looks === 0 || fits()) return;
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
        // A still picture would freeze the host's held reading and cut off the flight.
        if (content.querySelector(`[${ARRIVING_ATTRIBUTE}]`)) {
          schedule("relax");
          return;
        }
        // A zoomed seat gives its rows different room, so their card sizes are only true for the zoom they were solved at, and a
        // seat that would fit at full size can look as if it did not. Try full size for real.
        busy = true;
        hold();
        setZoom("");
        afterRowsResolve(() => {
          if (fits(true)) {
            done();
            return;
          }
          setZoom(zoomed);
          afterRowsResolve(fitSettled);
        });
        return;
      }
      if (fits()) {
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
        const regrouped = (record.attributeName === "data-expanded-groups" || record.attributeName === "data-regroup") && now !== record.oldValue;
        const fanClosed = record.attributeName === "data-fan-reserve" && Number(now ?? 0) < Number(record.oldValue ?? 0);
        if (regrouped || fanClosed) kind = "relax";
        else kind ??= "tighten";
      }
      if (kind) schedule(kind);
    });
    changed.observe(content, {
      childList: true, subtree: true, attributeOldValue: true,
      attributeFilter: ["data-fan-reserve", "data-tap-angle", "data-expanded-groups", "data-regroup"],
    });

    let pane = "";
    let resizeFrame = 0;
    const resized = new ResizeObserver(([entry]) => {
      const size = `${Math.round(entry.contentRect.width)}x${Math.round(entry.contentRect.height)}`;
      const before = pane;
      pane = size;
      if (!before || before === size) return;
      // Keep the seat inside its pane while it is being resized, then try full size once it stops.
      cancelAnimationFrame(resizeFrame);
      resizeFrame = requestAnimationFrame(() => {
        if (!busy) fit();
        schedule("relax");
      });
    });
    if (content.parentElement) resized.observe(content.parentElement);

    let preferences = layoutPreferences();
    const unsubscribe = usePreferencesStore.subscribe(() => {
      const now = layoutPreferences();
      if (now !== preferences) schedule("relax");
      preferences = now;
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

  // A zoom is otherwise only taken back by one of the changes above, so a seat shrunk by a look that misread a passing card
  // would stay small for the rest of the game. Each new `quietAt` (the caller's points the game reaches every turn) tries full
  // size again.
  const quietRef = useRef(quietAt);
  useLayoutEffect(() => {
    if (quietRef.current === quietAt) return;
    quietRef.current = quietAt;
    relaxRef.current();
  }, [quietAt]);
}
