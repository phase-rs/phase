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

/** Whether a picture of an old label is still showing where the pointer went down: the press would land on words not yet shown. */
const coveredByFading = (event: PointerEvent, button: HTMLElement | null) => {
  const panel = event.currentTarget as Element;
  const shown = (el: Element) => el.querySelector("[data-corner-label]")?.textContent?.trim() ?? "";
  const sameAsButton = (picture: HTMLElement) =>
    button !== null && picture.dataset.cornerWas === button.dataset.cornerPress && shown(picture) === shown(button);
  const within = (box: DOMRect) =>
    event.clientX >= box.left && event.clientX <= box.right && event.clientY >= box.top && event.clientY <= box.bottom;
  return Array.from(panel.querySelectorAll<HTMLElement>(".corner-action-fading > *")).some((picture) => {
    // A picture inside the offers list shows only where the list does.
    const host = picture.parentElement?.parentElement;
    // A picture of the very button under the pointer (only its look changes, as when an online game answers) hides no words.
    return !sameAsButton(picture) && Number(getComputedStyle(picture).opacity) > 0 && within(picture.getBoundingClientRect())
      && (!host || host === panel || within(host.getBoundingClientRect()));
  });
};

/**
 * Keeps a pointer press on the action the player could see when they made it. The panel's buttons change under a resting
 * pointer as the game moves on, so a click is dropped when:
 * - the button offered another action when the pointer went down than it does on release;
 * - the pointer went down in the first half of a crossfade on that button, while its old words still showed, or over a
 *   picture of an old button that is still fading out (the offer that slid into its place shows its own words already);
 * - it is the fast second click of a double click, and the first one landed on another action (End turn turns into
 *   Stop passing in the same place: the second click would act on words the player had not read).
 * A confirmation names the action it confirms in `data-corner-confirms`. When that action was
 * the panel's last accepted pointer click, a press on its confirmation repeats the same choice, so a double click on Attack
 * with None declares no attackers: neither the crossfade nor the double-click rule drops it.
 * Any other press acts at once: during the rest of the movement, and whenever no crossfade runs (the panel's first
 * buttons, a change of screen size, no animations). Actions are told apart by `data-corner-press`.
 */
export function useCornerPressGuard() {
  const down = useRef<{ press: string | null; early: boolean } | null>(null);
  const clicked = useRef<string | null>(null);

  return {
    onPointerDownCapture: (event: PointerEvent) => {
      const button = buttonOf(event.target);
      down.current = { press: button?.dataset.cornerPress ?? null, early: !!button && (wordsHidden(button) || coveredByFading(event, button)) };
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
      const repeats = button?.dataset.cornerConfirms === previous;
      const dropped = (began !== null && began.press !== press)
        || (!repeats && (began?.early || (event.detail > 1 && previous !== null && previous !== press)));
      if (!dropped) {
        clicked.current = press;
        return;
      }
      event.preventDefault();
      event.stopPropagation();
    },
  };
}
