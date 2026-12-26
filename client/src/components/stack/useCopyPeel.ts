import { useLayoutEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";

import type { GameEvent, ObjectId } from "../../adapter/types.ts";
import { drawMotionPreference } from "../../animation/cardFlightTiming.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";

/** How long a copy takes to lift off the spell it copies, at normal speed. */
export const COPY_PEEL_MS = 264;
/** The longest a copy waits for the pile to settle before flying anyway. */
const MAX_WAIT_MS = 1500;
/** An announcement older than this is history: a panel opened again, or a tab come back to. */
const FRESH_MS = 1500;

type SpellCopied = Extract<GameEvent, { type: "SpellCopied" }>;

/**
 * On a copy's card until it has landed: `waiting` hides it, and in both states it
 * leaves the mouse to what is under it (index.css). Not inline styles: the
 * entry's layout motion clears an inline `visibility` when the pile changes size.
 */
export const COPY_PEEL_ATTRIBUTE = "data-copy-peel";

/** The announcements already flown, so a card drawn again does not fly again. */
const flown = new WeakSet<GameEvent>();
/** When each copy that may fly was shown, on a visible page. */
const shown = new WeakMap<GameEvent, number>();
/**
 * The spells copied since a player last had priority. For each original spell, only its
 * first copy before players next receive priority is eligible to fly, even when target
 * choices span several updates.
 */
const beingCopied = new Set<ObjectId>();
/** The boxes opened for flights in progress: how many flights need each, and its inline value before. */
const openNodes = new WeakMap<HTMLElement, { owners: number; was: string }>();

/**
 * The copies that are drawn as a row of their own until they join their group, each with
 * its announcement and the timer that lets it go when no row has started its flight while
 * it was fresh. Once one has, only the end of that flight does.
 */
const arriving = new Map<ObjectId, { event: SpellCopied; timer: ReturnType<typeof setTimeout> }>();
const arrivingListeners = new Set<() => void>();
let arrivingSnapshot: ReadonlySet<ObjectId> = new Set();

function publishArriving() {
  arrivingSnapshot = new Set(arriving.keys());
  for (const listener of arrivingListeners) listener();
}

function dropArriving(objectId: ObjectId) {
  clearTimeout(arriving.get(objectId)?.timer);
  if (!arriving.delete(objectId)) return;
  publishArriving();
}

function clearArriving() {
  for (const { timer } of arriving.values()) clearTimeout(timer);
  if (arriving.size === 0) return;
  arriving.clear();
  publishArriving();
}

function addArriving(event: SpellCopied, shownAt: number) {
  if (arrivingListeners.size === 0 || arriving.has(event.data.object_id)) return;
  const objectId = event.data.object_id;
  arriving.set(objectId, {
    event,
    timer: setTimeout(() => dropArriving(objectId), Math.max(0, shownAt + FRESH_MS - performance.now())),
  });
  publishArriving();
}

/** With the animations off, the copies that have arrived count as shown: none flies when they come on. */
export function settleArrivingCopies() {
  if (arriving.size === 0) return;
  for (const { event } of arriving.values()) flown.add(event);
  clearArriving();
}

function subscribeArriving(listener: () => void): () => void {
  arrivingListeners.add(listener);
  return () => {
    arrivingListeners.delete(listener);
    if (arrivingListeners.size === 0) clearArriving();
  };
}

function getArrivingSnapshot(): ReadonlySet<ObjectId> {
  return arrivingSnapshot;
}

/** The ids of the copies that need their own row apart from the group they will join. */
export function useArrivingCopies(): ReadonlySet<ObjectId> {
  return useSyncExternalStore(subscribeArriving, getArrivingSnapshot, getArrivingSnapshot);
}

type Game = ReturnType<typeof useGameStore.getState>;
/** The game was undone, rewound or replaced. */
const turnedBack = (next: Game, previous: Game) => next.pendingUndoId !== previous.pendingUndoId
  || next.rewindCount !== previous.rewindCount
  || next.gameSessionGeneration !== previous.gameSessionGeneration;

function* firstCopyAnnouncements(events: readonly GameEvent[]) {
  const originals = new Set(beingCopied);
  for (const event of events) {
    if (event.type !== "SpellCopied" || originals.has(event.data.original_id)) continue;
    originals.add(event.data.original_id);
    yield event;
  }
}

/** Copies eligible for temporary rows when a snapshot currently being presented commits. */
export function incomingCopyIds(events: readonly GameEvent[]): ReadonlySet<ObjectId> {
  const ids = new Set<ObjectId>();
  for (const event of firstCopyAnnouncements(events)) {
    if (!flown.has(event)) ids.add(event.data.object_id);
  }
  return ids;
}

useGameStore.subscribe((state, previous) => {
  if (turnedBack(state, previous)) {
    beingCopied.clear();
    clearArriving();
  }
  if (state.announcedEvents !== previous.announcedEvents) {
    for (const event of firstCopyAnnouncements(state.announcedEvents ?? [])) {
      beingCopied.add(event.data.original_id);
      // An update caught up on without its animations, as after a hidden tab, is not in `presentedEvents`.
      if (!document.hidden && state.presentedEvents?.has(event) && !shown.has(event)) shown.set(event, performance.now());
      const shownAt = shown.get(event);
      if (shownAt !== undefined && !flown.has(event)) addArriving(event, shownAt);
    }
  }
  // Players get priority only once the copying effect has finished.
  if (!state.gameState || state.waitingFor?.type === "Priority") beingCopied.clear();
});

/** The announcement that this entry is a new copy, if it is one that flies. Any other arrives as any entry does. */
function newCopy(entryId: ObjectId): SpellCopied | null {
  const own = (useGameStore.getState().announcedEvents ?? [])
    .find((event): event is SpellCopied => event.type === "SpellCopied" && event.data.object_id === entryId);
  return own && !flown.has(own) && performance.now() - (shown.get(own) ?? -Infinity) < FRESH_MS ? own : null;
}

/**
 * A copy of a spell lifts out of the original and settles into its own place, so
 * it can be told apart from a spell that was cast. Returns whether the copy's
 * arrival replaces the usual entrance. When flights are disabled, a fresh copy
 * appears in place. Disabling flights, speed 0 or cancellation also ends a peel.
 */
export function useCopyPeel(entryId: ObjectId | null, ref: RefObject<HTMLElement | null>, speed: number, allowFlight = true): boolean {
  // Decided once, at the entry's first drawing: a later change of speed neither starts nor repeats a flight.
  const [first] = useState(() => {
    const copy = entryId === null ? null : newCopy(entryId);
    return copy ? { copy, speed: allowFlight ? speed : 0, allowFlight } : null;
  });
  const flight = first && first.speed > 0 ? first : null;
  // A copy first drawn without its flight will not fly when motion comes on later: its
  // announcement is history. In an effect, since rendering must not write shared state.
  useLayoutEffect(() => {
    if (first && !(first.speed > 0)) flown.add(first.copy);
  }, [first]);
  // Ends a peel still waiting or flying.
  const stop = useRef(() => {});
  const mounted = useRef(false);
  useLayoutEffect(() => {
    if (!allowFlight || !(speed > 0)) stop.current();
  }, [allowFlight, speed]);
  useLayoutEffect(() => {
    const card = ref.current;
    if (!flight || !card?.animate) return;
    const { copy, speed: pace } = flight;
    const doc = card.ownerDocument;
    flown.add(copy);
    clearTimeout(arriving.get(copy.data.object_id)?.timer);
    let frame = 0;
    let undo = () => {};
    let unwatch = () => {};
    // Its row may now join a group.
    const landed = () => {
      unwatch();
      dropArriving(copy.data.object_id);
    };
    const stopMotion = () => {
      cancelAnimationFrame(frame);
      card.removeAttribute(COPY_PEEL_ATTRIBUTE);
      undo();
      unwatch();
    };
    const end = () => {
      stopMotion();
      landed();
    };
    mounted.current = true;
    const unmount = () => {
      stopMotion();
      mounted.current = false;
      // Not at once: StrictMode takes the row out and puts it back in the same task.
      queueMicrotask(() => {
        if (!mounted.current) dropArriving(copy.data.object_id);
      });
    };
    unwatch = watchCancel(end);
    stop.current = end;
    // A spell that copied itself, or was countered since, is leaving or gone: there is nothing to lift off.
    if (!spellOnStack(doc, copy.data.original_id)) {
      undo = arrive(card, pace, landed);
      return unmount;
    }
    // Unseen until the resolving spell has left and the pile has come to rest.
    card.setAttribute(COPY_PEEL_ATTRIBUTE, "waiting");
    const deadline = performance.now() + MAX_WAIT_MS;
    let still = 0;
    let last = "";
    const settle = () => {
      const box = card.getBoundingClientRect();
      const now = [box.x, box.y, box.width].map(Math.round).join();
      still = now === last && !doc.querySelector("[data-stack-departing]") ? still + 1 : 0;
      last = now;
      if (still < 3 && performance.now() < deadline) {
        frame = requestAnimationFrame(settle);
        return;
      }
      card.removeAttribute(COPY_PEEL_ATTRIBUTE);
      // Looked up again: the original may have left the stack, or been drawn anew, while this waited.
      const original = spellOnStack(doc, copy.data.original_id);
      undo = original && inSight(original) ? fly(card, original, pace, landed) : arrive(card, pace, landed);
    };
    frame = requestAnimationFrame(settle);
    return unmount;
  }, [flight, ref]);
  return flight !== null || first?.allowFlight === false;
}

/** Calls `cancel` when the presentation is skipped or abandoned, the game is undone, rewound or replaced, or reduced motion is turned on. */
function watchCancel(cancel: () => void): () => void {
  const presentation = useAnimationStore.subscribe((next, previous) => {
    if (next.presentationCancellationGeneration !== previous.presentationCancellationGeneration) cancel();
  });
  const game = useGameStore.subscribe((next, previous) => {
    if (turnedBack(next, previous)) cancel();
  });
  // Listened for here: `useReducedMotion` does not draw the entry again when the setting changes.
  const motion = drawMotionPreference();
  const onMotion = () => {
    if (motion?.matches) cancel();
  };
  motion?.addEventListener?.("change", onMotion);
  return () => {
    presentation();
    game();
    motion?.removeEventListener?.("change", onMotion);
  };
}

/** The card that shows a spell still on the stack. A grouped spell carries its members' ids on one card. */
function spellOnStack(doc: Document, id: ObjectId): HTMLElement | null {
  const live = ":not([data-stack-departing])";
  return doc.querySelector<HTMLElement>(`[data-stack-entry="${id}"]${live}, [data-grouped-ids~="${id}"]${live}`);
}

/** The arrival of any other entry, for a copy with no original in sight. Returns how to end it early. */
function arrive(card: HTMLElement, speed: number, landed: () => void): () => void {
  const arrival = card.animate(
    [{ opacity: 0, translate: "30px 0px", scale: "0.9" }, { opacity: 1, translate: "0px 0px", scale: "1" }],
    { duration: COPY_PEEL_MS * Math.min(speed, 1), easing: "ease-out" },
  );
  arrival.onfinish = landed;
  return () => arrival.cancel();
}

/** Whether no scrolling box around `element` has it scrolled wholly out of view. */
function inSight(element: HTMLElement): boolean {
  const box = element.getBoundingClientRect();
  for (let node = element.parentElement; node && node !== element.ownerDocument.body; node = node.parentElement) {
    if (node.scrollHeight <= node.clientHeight + 1) continue;
    const view = node.getBoundingClientRect();
    if (box.bottom <= view.top || box.top >= view.bottom) return false;
  }
  return true;
}

/**
 * The flying copy lets the mouse through, so that hover stays with the card under it. A
 * click made where the copy is what the player sees must not reach that card: it is
 * dropped. Returns how to end this; a press on the copy that is still held then keeps
 * it until its click, which the covered card would get.
 */
function guardCovered(card: HTMLElement): () => void {
  const doc = card.ownerDocument;
  const view = doc.defaultView;
  if (!view) return () => {};
  // Whether the open press was made on the copy; null without one that began in flight.
  let onCopy: boolean | null = null;
  let over = false;
  const copyIsOnTop = ({ clientX, clientY }: MouseEvent) => {
    const state = card.getAttribute(COPY_PEEL_ATTRIBUTE);
    card.removeAttribute(COPY_PEEL_ATTRIBUTE);
    const top = doc.elementFromPoint(clientX, clientY);
    if (state !== null) card.setAttribute(COPY_PEEL_ATTRIBUTE, state);
    return card.contains(top);
  };
  const remove = () => {
    view.removeEventListener("pointerdown", down, true);
    view.removeEventListener("pointercancel", cancel, true);
    view.removeEventListener("click", click, true);
  };
  const cancel = () => {
    onCopy = null;
    if (over) remove();
  };
  const down = (event: PointerEvent) => {
    // The press held at the landing ended without a click.
    if (over) remove();
    else onCopy = copyIsOnTop(event);
  };
  const click = (event: MouseEvent) => {
    // From the keyboard: it is where the focus is.
    if (event.detail === 0) return;
    if (onCopy ?? (!over && copyIsOnTop(event))) {
      event.preventDefault();
      event.stopPropagation();
    }
    cancel();
  };
  view.addEventListener("pointerdown", down, true);
  view.addEventListener("pointercancel", cancel, true);
  view.addEventListener("click", click, true);
  return () => {
    over = true;
    if (!onCopy) remove();
  };
}

/** Out of the original, swinging left, into its own place. Returns how to end it early. */
function fly(card: HTMLElement, original: HTMLElement, speed: number, landed: () => void): () => void {
  const from = original.getBoundingClientRect();
  const to = card.getBoundingClientRect();
  // Screen pixels to the card's own: the stack may be drawn scaled.
  const scale = card.offsetWidth ? to.width / card.offsetWidth : 1;
  const dx = (from.left - to.left) / scale;
  const dy = (from.top - to.top) / scale;
  const side = Math.min(70, (to.width / scale) * 0.4);
  // The panel cuts off whatever leaves it; it is opened for the length of the flight.
  const opened: HTMLElement[] = [];
  for (let node = card.parentElement; node && node !== card.ownerDocument.body; node = node.parentElement) {
    let open = openNodes.get(node);
    // Already open for another copy's flight: hold it too, so that flight's landing does not clip this one.
    if (!open) {
      const style = getComputedStyle(node);
      // A pile that is scrolling keeps its scroll: opening it would jump the pile and lock it.
      const scrolls = node.scrollHeight > node.clientHeight + 1 && (style.overflowY === "auto" || style.overflowY === "scroll");
      if (scrolls || (style.overflowX === "visible" && style.overflowY === "visible")) continue;
      open = { owners: 0, was: node.style.overflow };
      openNodes.set(node, open);
      node.style.overflow = "visible";
    }
    open.owners += 1;
    opened.push(node);
  }
  card.setAttribute(COPY_PEEL_ATTRIBUTE, "flying");
  const unguard = guardCovered(card);
  const close = () => {
    unguard();
    card.removeAttribute(COPY_PEEL_ATTRIBUTE);
    for (const node of opened.splice(0)) {
      const open = openNodes.get(node)!;
      open.owners -= 1;
      if (open.owners > 0) continue;
      node.style.overflow = open.was;
      openNodes.delete(node);
      // A pile that outgrew its room meanwhile could not scroll to its end while it was open.
      if (/auto|scroll/.test(getComputedStyle(node).overflowY)) node.scrollTop = node.scrollHeight;
    }
  };
  const glow = (size: number) => `drop-shadow(0 0 ${size}px #67e8f9)`;
  // `translate` and `scale`, not `transform`: the entry's own layout motion keeps that one.
  const flight = card.animate(
    [
      { translate: `${dx}px ${dy}px`, scale: "1", filter: glow(0) },
      { translate: `${dx / 2 - side}px ${dy / 2}px`, scale: "1.06", filter: glow(14), offset: 0.45 },
      { translate: "0px 0px", scale: "1", filter: glow(0) },
    ],
    { duration: COPY_PEEL_MS * Math.min(speed, 1), easing: "cubic-bezier(0.2, 0.7, 0.3, 1)" },
  );
  flight.onfinish = () => {
    close();
    landed();
  };
  return () => {
    flight.cancel();
    close();
  };
}
