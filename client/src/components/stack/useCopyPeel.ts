import { useLayoutEffect, useState, type RefObject } from "react";

import type { GameEvent, ObjectId } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";

/** How long a copy takes to lift off the spell it copies, at normal speed. */
export const COPY_PEEL_MS = 480;
/** The resolving spell that made the copy fades first. */
const COPY_PEEL_DELAY_MS = 150;

type SpellCopied = Extract<GameEvent, { type: "SpellCopied" }>;

/** The announcements already flown, so a card drawn again does not fly again. */
const flown = new WeakSet<GameEvent>();

/**
 * The announcement that this entry is a new copy. Of several copies of one spell
 * in a batch only the first flies: the rest arrive as any entry does.
 */
function newCopy(entryId: ObjectId): SpellCopied | null {
  const events = useGameStore.getState().announcedEvents ?? [];
  const own = events.find((event): event is SpellCopied => event.type === "SpellCopied" && event.data.object_id === entryId);
  if (!own || flown.has(own)) return null;
  const first = events.find((event) => event.type === "SpellCopied" && event.data.original_id === own.data.original_id);
  return first === own ? own : null;
}

/**
 * CR 707.10: a copy of a spell lifts out of the original and settles into its own
 * place, so it can be told apart from a spell that was cast. Returns whether this
 * entry flies in that way, so that it takes no other arrival motion.
 */
export function useCopyPeel(entryId: ObjectId, ref: RefObject<HTMLElement | null>, speed: number): boolean {
  const [copy] = useState(() => (speed > 0 ? newCopy(entryId) : null));
  useLayoutEffect(() => {
    const card = ref.current;
    if (!copy || !card?.animate) return;
    const original = card.ownerDocument.querySelector(`[data-stack-entry="${copy.data.original_id}"]`);
    if (!original) return;
    flown.add(copy);
    const from = original.getBoundingClientRect();
    const to = card.getBoundingClientRect();
    // Screen pixels to the card's own: the stack may be drawn scaled.
    const scale = card.offsetWidth ? to.width / card.offsetWidth : 1;
    const pace = Math.min(speed, 1);
    // `translate`, not `transform`: the entry's own layout motion keeps that one.
    const flight = card.animate(
      [{ translate: `${(from.left - to.left) / scale}px ${(from.top - to.top) / scale}px` }, { translate: "0px 0px" }],
      { duration: COPY_PEEL_MS * pace, delay: COPY_PEEL_DELAY_MS * pace, easing: "cubic-bezier(0.22, 1, 0.36, 1)", fill: "backwards" },
    );
    return () => flight.cancel();
  }, [copy, ref, speed]);
  return copy !== null;
}
