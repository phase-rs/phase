import { useLayoutEffect, useRef, useState, type RefObject } from "react";

import type { GameEvent, ObjectId } from "../../adapter/types.ts";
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
/** When each announcement was published, to a visible page. */
const published = new WeakMap<GameEvent, number>();

useGameStore.subscribe((state, previous) => {
  if (state.announcedEvents === previous.announcedEvents || document.hidden) return;
  for (const event of state.announcedEvents ?? []) {
    if (event.type === "SpellCopied" && !published.has(event)) published.set(event, performance.now());
  }
});

/**
 * The announcement that this entry is a new copy. Of several copies of one spell
 * in a batch only the first flies: the rest arrive as any entry does.
 */
function newCopy(entryId: ObjectId): SpellCopied | null {
  const events = useGameStore.getState().announcedEvents ?? [];
  const own = events.find((event): event is SpellCopied => event.type === "SpellCopied" && event.data.object_id === entryId);
  if (!own || flown.has(own) || !(performance.now() - (published.get(own) ?? -Infinity) < FRESH_MS)) return null;
  const first = events.find((event) => event.type === "SpellCopied" && event.data.original_id === own.data.original_id);
  return first === own ? own : null;
}

/**
 * CR 707.10: a copy of a spell lifts out of the original and settles into its own
 * place, so it can be told apart from a spell that was cast. Returns whether this
 * entry flies in that way, so that it takes no other arrival motion. A `speed` of
 * 0 shows it at once, also while it waits.
 */
export function useCopyPeel(entryId: ObjectId, ref: RefObject<HTMLElement | null>, speed: number): boolean {
  // Decided once, at the entry's first drawing: a later change of speed neither starts nor repeats a flight.
  const [flight] = useState(() => {
    const copy = speed > 0 ? newCopy(entryId) : null;
    return copy ? { copy, speed } : null;
  });
  const latestSpeed = useRef(speed);
  useLayoutEffect(() => {
    latestSpeed.current = speed;
  }, [speed]);
  useLayoutEffect(() => {
    const card = ref.current;
    if (!flight || !card?.animate) return;
    const { copy, speed: pace } = flight;
    const doc = card.ownerDocument;
    flown.add(copy);
    // A spell that copied itself, or was countered since, is leaving or gone: there is nothing to lift off.
    if (!spellOnStack(doc, copy.data.original_id)) return arrive(card, pace);
    // Unseen until the resolving spell has left and the pile has come to rest.
    card.setAttribute(COPY_PEEL_ATTRIBUTE, "waiting");
    let frame = 0;
    const deadline = performance.now() + MAX_WAIT_MS;
    let still = 0;
    let last = "";
    let undo = () => {};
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
      // Motion switched off while it waited: just show the copy.
      if (!(latestSpeed.current > 0)) return;
      // Looked up again: the original may have left the stack, or been drawn anew, while this waited.
      const original = spellOnStack(doc, copy.data.original_id);
      undo = original && inSight(original) ? fly(card, original, pace) : arrive(card, pace);
    };
    frame = requestAnimationFrame(settle);
    return () => {
      cancelAnimationFrame(frame);
      card.removeAttribute(COPY_PEEL_ATTRIBUTE);
      undo();
    };
  }, [flight, ref]);
  return flight !== null;
}

/** The card that shows a spell still on the stack. A grouped spell carries its members' ids on one card. */
function spellOnStack(doc: Document, id: ObjectId): HTMLElement | null {
  const live = ":not([data-stack-departing])";
  return doc.querySelector<HTMLElement>(`[data-stack-entry="${id}"]${live}, [data-grouped-ids~="${id}"]${live}`);
}

/** The arrival of any other entry, for a copy with no original in sight. Returns how to end it early. */
function arrive(card: HTMLElement, speed: number): () => void {
  const arrival = card.animate(
    [{ opacity: 0, translate: "30px 0px", scale: "0.9" }, { opacity: 1, translate: "0px 0px", scale: "1" }],
    { duration: COPY_PEEL_MS * Math.min(speed, 1), easing: "ease-out" },
  );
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

/** Out of the original, swinging left, into its own place. Returns how to end it early. */
function fly(card: HTMLElement, original: HTMLElement, speed: number): () => void {
  const from = original.getBoundingClientRect();
  const to = card.getBoundingClientRect();
  // Screen pixels to the card's own: the stack may be drawn scaled.
  const scale = card.offsetWidth ? to.width / card.offsetWidth : 1;
  const dx = (from.left - to.left) / scale;
  const dy = (from.top - to.top) / scale;
  const side = Math.min(70, (to.width / scale) * 0.4);
  // The panel cuts off whatever leaves it; it is opened for the length of the flight.
  const opened: [HTMLElement, string][] = [];
  for (let node = card.parentElement; node && node !== card.ownerDocument.body; node = node.parentElement) {
    const style = getComputedStyle(node);
    // A pile that is scrolling keeps its scroll: opening it would jump the pile and lock it.
    const scrolls = node.scrollHeight > node.clientHeight + 1 && (style.overflowY === "auto" || style.overflowY === "scroll");
    if (!scrolls && (style.overflowX !== "visible" || style.overflowY !== "visible")) {
      opened.push([node, node.style.overflow]);
      node.style.overflow = "visible";
    }
  }
  card.setAttribute(COPY_PEEL_ATTRIBUTE, "flying");
  const close = () => {
    card.removeAttribute(COPY_PEEL_ATTRIBUTE);
    for (const [node, was] of opened.splice(0)) node.style.overflow = was;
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
  flight.onfinish = close;
  return () => {
    flight.cancel();
    close();
  };
}
