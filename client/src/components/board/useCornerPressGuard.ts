import { type MouseEvent, type PointerEvent, type RefObject, useLayoutEffect, useRef } from "react";

import { controlMotionMs } from "../../animation/controlMotion.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";

interface Offer { press: string; since: number }
const buttonOf = (target: EventTarget) => (target as Element).closest<HTMLElement>("button[data-corner-press]");

/**
 * Keeps a pointer press on the action the player could see when they made it. The panel's buttons change under a resting
 * pointer as the game moves on, so a click is dropped when:
 * - the button offered another action when the pointer went down than it does on release;
 * - the pointer went down in the first half of the crossfade to another action, while the old words still showed;
 * - it is the fast second click of a double click, and the first one landed on another action (End turn turns into
 *   Stop passing in the same place, and the second click would undo the first).
 * Any other press acts at once, also during the rest of the movement. Actions are told apart by `data-corner-press`.
 */
export function useCornerPressGuard(panelRef: RefObject<HTMLElement | null>) {
  const pace = usePresentationPace();
  const offers = useRef(new Map<string, Offer>());
  const down = useRef<{ press: string | null; early: boolean } | null>(null);
  const clicked = useRef<string | null>(null);

  useLayoutEffect(() => {
    const before = offers.current;
    const now = new Map<string, Offer>();
    for (const button of panelRef.current?.querySelectorAll<HTMLElement>("button[data-corner-press]") ?? []) {
      const slot = button.dataset.cornerSlot!, press = button.dataset.cornerPress!;
      const was = before.get(slot);
      now.set(slot, was?.press === press ? was : { press, since: performance.now() });
    }
    offers.current = now;
  });

  return {
    onPointerDownCapture: (event: PointerEvent) => {
      const button = buttonOf(event.target);
      const offer = button && offers.current.get(button.dataset.cornerSlot!);
      down.current = {
        press: button?.dataset.cornerPress ?? null,
        early: !!offer && performance.now() - offer.since < controlMotionMs(pace) / 2,
      };
    },
    onClickCapture: (event: MouseEvent) => {
      // A keyboard or scripted click has no pointer press behind it.
      if (event.detail === 0) return;
      const press = buttonOf(event.target)?.dataset.cornerPress ?? null;
      const began = down.current, previous = clicked.current;
      down.current = null;
      const dropped = (began !== null && (began.early || began.press !== press))
        || (event.detail > 1 && previous !== null && previous !== press);
      if (!dropped) {
        clicked.current = press;
        return;
      }
      event.preventDefault();
      event.stopPropagation();
    },
  };
}
