import { type MouseEvent, type PointerEvent, useRef } from "react";

const buttonOf = (target: EventTarget) => (target as Element).closest<HTMLElement>("button[data-corner-press]");

/** An opacity animation still in its first half: the words it brings in are not showing yet. */
const hidesWords = (animation: Animation) => {
  const effect = animation.effect as KeyframeEffect | null;
  if (animation.playState !== "running" || typeof effect?.getKeyframes !== "function") return false;
  const progress = effect.getComputedTiming().progress;
  return progress != null && progress < 0.5 && effect.getKeyframes().some((frame) => "opacity" in frame);
};

/** True while the crossfade still shows the button's old words over it (or nothing yet, for a new button). */
const wordsHidden = (button: HTMLElement) =>
  [button, ...button.querySelectorAll<HTMLElement>("[data-corner-label]")]
    .some((el) => el.getAnimations?.().some(hidesWords) ?? false);

/**
 * Keeps a pointer press on the action the player could see when they made it. The panel's buttons change under a resting
 * pointer as the game moves on, so a click is dropped when:
 * - the button offered another action when the pointer went down than it does on release;
 * - the pointer went down in the first half of a crossfade on that button, while its old words still showed;
 * - it is the fast second click of a double click, and the first one landed on another action (End turn turns into
 *   Stop passing in the same place, and Attack with None into its confirmation: the second click would act on words
 *   the player had not read).
 * Any other press acts at once: during the rest of the movement, and whenever no crossfade runs (the panel's first
 * buttons, a change of screen size, no animations). Actions are told apart by `data-corner-press`.
 */
export function useCornerPressGuard() {
  const down = useRef<{ press: string | null; early: boolean } | null>(null);
  const clicked = useRef<string | null>(null);

  return {
    onPointerDownCapture: (event: PointerEvent) => {
      const button = buttonOf(event.target);
      down.current = { press: button?.dataset.cornerPress ?? null, early: !!button && wordsHidden(button) };
    },
    onClickCapture: (event: MouseEvent) => {
      const button = buttonOf(event.target);
      // A keyboard or scripted click has no pointer press behind it: only the combat confirmations opt in,
      // and only while their words are still hidden.
      if (event.detail === 0) {
        if (!button?.hasAttribute("data-corner-guard-keys") || !wordsHidden(button)) return;
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      const press = button?.dataset.cornerPress ?? null;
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
