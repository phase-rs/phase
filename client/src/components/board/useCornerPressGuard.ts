import { type MouseEvent, type PointerEvent, useRef } from "react";

const buttonOf = (target: EventTarget) => (target as Element).closest<HTMLElement>("button[data-corner-press]");

// Corner fades run linearly on the document timeline. A queued pointer event
// can predate the midpoint even though the current frame is already past it.
function beforeHalf(animation: Animation, at?: number) {
  const timing = animation.effect?.getComputedTiming();
  if (at != null && at > 0 && typeof animation.startTime === "number" && typeof timing?.duration === "number") {
    return at < animation.startTime + timing.duration / 2;
  }
  return timing?.progress == null ? undefined : timing.progress < 0.5;
}

/** An opacity animation still in its first half: the words it brings in are not showing yet. */
const hidesWords = (animation: Animation, at?: number) => {
  const effect = animation.effect as KeyframeEffect | null;
  if (animation.playState !== "running" || typeof effect?.getKeyframes !== "function") return false;
  return beforeHalf(animation, at) && effect.getKeyframes().some((frame) => "opacity" in frame);
};

/** True while the crossfade still shows the button's old words over it (or nothing yet, for a new button). */
const wordsHiddenAt = (button: HTMLElement, at?: number) =>
  [button, ...button.querySelectorAll<HTMLElement>("[data-corner-label]")]
    .some((el) => el.getAnimations?.().some((animation) => hidesWords(animation, at)) ?? false);

export const wordsHidden = (button: HTMLElement) => wordsHiddenAt(button);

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
    if (sameAsButton(picture) || !within(picture.getBoundingClientRect())
      || (host && host !== panel && !within(host.getBoundingClientRect()))) return false;
    const fade = picture.getAnimations?.()[0];
    return (fade && beforeHalf(fade, event.timeStamp)) ?? Number(getComputedStyle(picture).opacity) > 0;
  });
};

/**
 * Keeps a pointer press on the action the player could see when they made it. The panel's buttons change under a resting
 * pointer as the game moves on, so a click is dropped when:
 * - the button offered another action when the pointer went down than it does on release;
 * - the pointer went down in the first half of a crossfade on that button, while its old words still showed, or over a
 *   picture of an old button in the first half of its fade (the offer that slid into its place shows its own words already);
 * - it is the fast second click of a double click, and the first one landed on another action (End turn turns into
 *   Stop passing in the same place, and Attack with None into its confirmation: the second click would act on words
 *   the player had not read). On a combat confirmation (`data-corner-confirmation`) only one click is spent this way: the
 *   next one confirms, however fast, once the words show. Elsewhere the whole run of fast clicks is dropped, so clicking
 *   End turn three times does not stop the passing.
 * Any other press acts at once: during the rest of the movement, and whenever no crossfade runs (the panel's first
 * buttons, a change of screen size, no animations). Actions are told apart by `data-corner-press`.
 */
export function useCornerPressGuard() {
  const down = useRef<{ press: string | null; early: boolean } | null>(null);
  const clicked = useRef<string | null>(null);
  /** Whether a confirmation has dropped a click since the last pointer click that acted. */
  const spent = useRef(false);

  return {
    onPointerDownCapture: (event: PointerEvent) => {
      const button = buttonOf(event.target);
      down.current = { press: button?.dataset.cornerPress ?? null, early: !!button && (wordsHiddenAt(button, event.timeStamp) || coveredByFading(event, button)) };
    },
    onClickCapture: (event: MouseEvent) => {
      const button = buttonOf(event.target);
      // A keyboard or scripted click has no pointer press behind it: only the combat confirmations and
      // pass controls opt in, and only while their words are still hidden.
      if (event.detail === 0) {
        if (!button?.hasAttribute("data-corner-guard-keys") || !wordsHidden(button)) return;
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      const press = button?.dataset.cornerPress ?? null;
      const began = down.current, previous = clicked.current;
      down.current = null;
      const confirmation = button?.hasAttribute("data-corner-confirmation") ?? false;
      const dropped = (began !== null && (began.early || began.press !== press))
        || (event.detail > 1 && previous !== null && previous !== press && !(confirmation && spent.current));
      if (!dropped) {
        clicked.current = press;
        spent.current = false;
        return;
      }
      if (confirmation) spent.current = true;
      event.preventDefault();
      event.stopPropagation();
    },
  };
}
