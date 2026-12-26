import { useCallback, useRef } from "react";

import type { PlayerId } from "../../adapter/types.ts";
import { OPPONENT_CARD_TURN } from "../hand/handFanPresentation.ts";
import { setFlightStyle } from "./flightStyle.ts";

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
  const preparePaint = useCallback((progress: number) => {
    const clipLayer = clipRef.current;
    const stripLayer = stripRef.current;
    const plateBox = clipLayer && opponentRow && ownerId !== undefined
      ? document.querySelector<HTMLElement>(`[data-player-hud="${ownerId}"]`)?.getBoundingClientRect()
      : undefined;
    const plateCut = plateBox && plateBox.width > 0 && plateBox.height > 0
      ? `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${plateBox.left}px ${plateBox.top}px, ${plateBox.left}px ${plateBox.bottom}px, ${plateBox.right}px ${plateBox.bottom}px, ${plateBox.right}px ${plateBox.top}px, ${plateBox.left}px ${plateBox.top}px)`
      : "";
    const box = stripLayer && opponentRow && ownerId !== undefined && progress > 0
      ? document.querySelector<HTMLElement>(`[data-opponent-hand-clip="${ownerId}"]`)?.getBoundingClientRect()
      : undefined;
    const edge = (open: number) => Math.max(0, open * progress);
    const stripCut = box && box.width > 0 && box.height > 0
      ? `inset(${edge(box.top)}px ${edge(window.innerWidth - box.right)}px ${edge(window.innerHeight - box.bottom)}px ${edge(box.left)}px)`
      : "";
    return () => {
      if (clipLayer) setFlightStyle(clipLayer, "clipPath", plateCut);
      if (stripLayer) setFlightStyle(stripLayer, "clipPath", stripCut);
    };
  }, [opponentRow, ownerId]);
  const paint = useCallback((progress: number) => preparePaint(progress)(), [preparePaint]);
  return { stripRef, clipRef, paint, preparePaint, turn: opponentRow ? OPPONENT_CARD_TURN : undefined };
}
