import { useCallback, useRef } from "react";

import type { PlayerId } from "../../adapter/types.ts";
import { OPPONENT_CARD_TURN } from "../hand/handFanPresentation.ts";

/** How far a landing card's strip cut has opened: uncut at takeoff, cut to the
 *  strip's edge as it arrives, so no painted pixel vanishes under the resting card. */
export function opponentRowStripProgress(t: number): number {
  const open = Math.min(1, Math.max(0, (t - 0.6) / 0.4));
  return 1 - (1 - open) ** 3;
}

/** The clipping and half-turn a card flight into an opponent's hand row shares
 *  with the row's resting cards (`OpponentHand`): the card passes under the
 *  seat's life plate, is clipped to a split seat's strip as it lands, and is
 *  turned like the cards already there. Both `HandDrawAnimation` and the
 *  Classic cast arc mount the same strip layer, plate layer and turning face. */
export function useOpponentRowFlight(opponentRow: boolean, ownerId: PlayerId | undefined) {
  const stripRef = useRef<HTMLDivElement>(null);
  const clipRef = useRef<HTMLDivElement>(null);
  const paint = useCallback((progress: number) => {
    const clipLayer = clipRef.current;
    if (clipLayer) {
      const plate = opponentRow && ownerId !== undefined
        ? document.querySelector<HTMLElement>(`[data-player-hud="${ownerId}"]`)
        : null;
      const box = plate?.getBoundingClientRect();
      clipLayer.style.clipPath = box && box.width > 0 && box.height > 0
        ? `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${box.left}px ${box.top}px, ${box.left}px ${box.bottom}px, ${box.right}px ${box.bottom}px, ${box.right}px ${box.top}px, ${box.left}px ${box.top}px)`
        : "";
    }
    const stripLayer = stripRef.current;
    if (!stripLayer) return;
    const strip = opponentRow && ownerId !== undefined
      ? document.querySelector<HTMLElement>(`[data-opponent-hand-clip="${ownerId}"]`)
      : null;
    const box = strip?.getBoundingClientRect();
    if (!box || box.width <= 0 || box.height <= 0 || progress <= 0) {
      stripLayer.style.clipPath = "";
      return;
    }
    const edge = (open: number) => Math.max(0, open * progress);
    stripLayer.style.clipPath = `inset(${edge(box.top)}px ${edge(window.innerWidth - box.right)}px ${edge(window.innerHeight - box.bottom)}px ${edge(box.left)}px)`;
  }, [opponentRow, ownerId]);
  return { stripRef, clipRef, paint, turn: opponentRow ? OPPONENT_CARD_TURN : undefined };
}
