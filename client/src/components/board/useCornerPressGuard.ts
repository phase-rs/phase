import { type MouseEvent, type PointerEvent, useEffect, useRef } from "react";
import { wordsWereHidden } from "./useCornerMotion.ts";

const buttonOf = (target: EventTarget) => (target as Element).closest<HTMLElement>("button[data-corner-press]");
const pointerIdOf = (event: globalThis.MouseEvent & { pointerId?: number }) => event.pointerId ?? 0;

/** An opacity animation still in its first half: the words it brings in are not showing yet. */
const hidesWords = (animation: Animation) => {
  const effect = animation.effect as KeyframeEffect | null;
  if (animation.playState !== "running" || typeof effect?.getKeyframes !== "function") return false;
  const progress = effect.getComputedTiming().progress;
  return progress != null && progress < 0.5 && effect.getKeyframes().some((frame) => "opacity" in frame);
};

/** True while the crossfade still shows the button's old words over it (or nothing yet, for a new button). */
export const wordsHidden = (button: HTMLElement, began?: number) =>
  [button, ...button.querySelectorAll<HTMLElement>("[data-corner-label]")]
    .some((el) => el.getAnimations?.().some(hidesWords) || (began !== undefined && wordsWereHidden(el, began)));

/** A picture in the second half of its fade: the words under it are showing. */
const pastHalf = (picture: HTMLElement) =>
  picture.getAnimations?.().some((animation) => (animation.effect?.getComputedTiming().progress ?? 0) >= 0.5) ?? false;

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
    return !sameAsButton(picture) && Number(getComputedStyle(picture).opacity) > 0 && !pastHalf(picture) && within(picture.getBoundingClientRect())
      && (!host || host === panel || within(host.getBoundingClientRect()));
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
export function useCornerPressGuard<T = never>() {
  const down = useRef(new Map<number, { press: string | null; early: boolean; data: T | undefined }>());
  const clicked = useRef<string | null>(null);
  /** Whether a confirmation has dropped a click since the last pointer click that acted. */
  const spent = useRef(false);

  useEffect(() => {
    const presses = down.current;
    const cancel = (event: globalThis.PointerEvent) => presses.delete(pointerIdOf(event));
    const release = (event: globalThis.PointerEvent) => {
      const id = pointerIdOf(event), press = presses.get(id);
      if (!press) return;
      // Let the release's click consume the record; also retire releases that produce no click.
      window.setTimeout(() => { if (presses.get(id) === press) presses.delete(id); });
    };
    window.addEventListener("pointercancel", cancel, true);
    window.addEventListener("pointerup", release, true);
    return () => {
      window.removeEventListener("pointercancel", cancel, true);
      window.removeEventListener("pointerup", release, true);
      presses.clear();
    };
  }, []);

  return {
    onPointerDownCapture: (event: PointerEvent, data?: T) => {
      const button = buttonOf(event.target);
      down.current.set(pointerIdOf(event.nativeEvent), {
        press: button?.dataset.cornerPress ?? null,
        early: !!button && (wordsHidden(button) || coveredByFading(event, button)),
        data,
      });
    },
    onClickCapture: (event: MouseEvent, accepts?: (data: T | undefined) => boolean) => {
      const button = buttonOf(event.target);
      const id = pointerIdOf(event.nativeEvent);
      const began = event.detail > 0 ? down.current.get(id) : undefined;
      if (event.detail > 0) down.current.delete(id);
      if (accepts && !accepts(began?.data)) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      // A keyboard or scripted click has no pointer press behind it: only the combat confirmations and
      // End turn / Pass All opt in, and only while their words are still hidden.
      if (event.detail === 0) {
        if (!button?.hasAttribute("data-corner-guard-keys") || !wordsHidden(button)) return;
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      const press = button?.dataset.cornerPress ?? null;
      const previous = clicked.current;
      const confirmation = button?.hasAttribute("data-corner-confirmation") ?? false;
      const dropped = (began !== undefined && (began.early || began.press !== press))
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
