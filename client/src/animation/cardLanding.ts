import type { ObjectId } from "../adapter/types.ts";
import { BOARD_ARRIVAL_FLASH_MS, BOARD_LAND_PRESS_MS, BOARD_LAND_PRESS_PEAK_MS } from "./boardMotion.ts";
import { landingSpecFor } from "./landingSpec.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { trackFlight } from "./presentationTail.ts";

interface Landing {
  incarnation: number;
  generation: number;
  seq: number;
  arrived: boolean;
  staggerStartMs?: number;
  cancel: () => void;
  arrive: (surface: HTMLElement, staggerStartMs: number) => void;
  onDropped?: () => void;
}
const landings = new Map<ObjectId, Landing>();
const LANDING_FALLBACK_MS = 160;

/** Only the event's engine-stamped entry authorizes a landing. The renderer
 *  must not infer it from the final object or from a reused id. This is a
 *  post-commit tail, never a dependency of the Director's StepLandings.
 *  Returns whether the landing was registered; `onDropped` runs if it is
 *  cancelled before any surface claims it. */
export function rememberCardLanding(
  id: ObjectId, incarnation: number | null | undefined, generation: number, seq: number,
  arrive: Landing["arrive"], onDropped?: () => void,
  fallbackSurface?: () => HTMLElement | null,
): boolean {
  const prior = landings.get(id);
  if (prior && (prior.generation > generation || (prior.generation === generation && prior.seq > seq))) return false;
  prior?.cancel();
  if (incarnation == null || !Number.isSafeInteger(incarnation) || incarnation < 0 || seq <= 0) return false;
  let timeout: ReturnType<typeof setTimeout> | undefined;
  const cancel = () => {
    if (landings.get(id) === landing) landings.delete(id);
    clearTimeout(timeout);
    unsubscribe();
    finish();
    if (!landing.arrived) landing.onDropped?.();
  };
  const finish = trackFlight(seq, cancel);
  const landing: Landing = { incarnation, generation, seq, arrived: false, cancel, arrive, onDropped };
  const unsubscribe = useGameStore.subscribe((game) => {
    if (game.gameSessionGeneration !== generation || game.lastCommittedSeq > seq) cancel();
    else if (game.lastCommittedSeq === seq && timeout === undefined) {
      const committedAtMs = performance.now();
      landing.staggerStartMs = committedAtMs;
      // A grouped or offscreen seat may never mount this object.
      timeout = setTimeout(() => {
        const surface = fallbackSurface?.();
        if (!surface) return cancel();
        // The fallback wait precedes the batch, not each card's slot delay.
        landing.staggerStartMs = committedAtMs + LANDING_FALLBACK_MS;
        takeCardLanding(id, landing.incarnation, generation, seq, surface);
      }, LANDING_FALLBACK_MS);
    }
  });
  landings.set(id, landing);
  return true;
}

export function takeCardLanding(
  id: ObjectId, incarnation: number, generation: number, committedSeq: number, surface: HTMLElement,
): void {
  const landing = landings.get(id);
  if (!landing || landing.arrived || landing.generation !== generation || landing.seq !== committedSeq || landing.incarnation !== incarnation) return;
  landing.arrived = true;
  try { landing.arrive(surface, landing.staggerStartMs ?? performance.now()); }
  finally { landing.cancel(); }
}

export function clearCardLandings(): void {
  for (const landing of landings.values()) landing.cancel();
}

export function playCardLanding(
  element: HTMLElement, objectId: ObjectId, pace: number, seq: number, signal?: AbortSignal,
): void {
  if (signal?.aborted || !(pace > 0) || typeof element.animate !== "function") return;
  const { pressX, pressY } = landingSpecFor(objectId);
  const animation = element.animate([
    { scale: "1 1" },
    { scale: `${pressX} ${pressY}`, offset: BOARD_LAND_PRESS_PEAK_MS / BOARD_LAND_PRESS_MS },
    { scale: "1 1" },
  ], { duration: BOARD_LAND_PRESS_MS * pace, easing: "linear" });
  const cancel = () => animation.cancel();
  const finish = trackFlight(seq, cancel);
  const settle = () => {
    signal?.removeEventListener("abort", cancel);
    finish();
  };
  signal?.addEventListener("abort", cancel, { once: true });
  void animation.finished.then(settle, settle);
}

/** No movement and no fade: a ring on the card that arrived, then gone. */
export function flashCardArrival(element: HTMLElement, pace: number, seq: number, signal?: AbortSignal): void {
  if (signal?.aborted || !(pace > 0)) return;
  const flash = document.createElement("div");
  flash.dataset.arrivalFlash = "";
  // Of the card on the board, not its face: a copy of a turning card's old face must not keep it.
  flash.dataset.liveMark = "";
  flash.setAttribute("aria-hidden", "true");
  flash.style.cssText = "position:absolute;inset:0;z-index:40;pointer-events:none;border-radius:6px;"
    + "box-shadow:0 0 0 3px rgba(253,230,138,0.95),0 0 16px 4px rgba(253,230,138,0.6)";
  element.appendChild(flash);
  let finish: () => void = () => {};
  const remove = () => {
    clearTimeout(timer);
    signal?.removeEventListener("abort", remove);
    flash.remove();
    finish();
  };
  const timer = setTimeout(remove, BOARD_ARRIVAL_FLASH_MS * pace);
  finish = trackFlight(seq, remove);
  signal?.addEventListener("abort", remove, { once: true });
}
