import { useGameStore } from "../../stores/gameStore.ts";
import { PT_GLOW_MS, PT_GLOW_STEP_MS } from "../types.ts";
import type { Choreography } from "../presenters/types.ts";

const WARM = "0 0 0 3px rgba(251,191,36,.95), 0 0 24px 10px rgba(251,191,36,.8)";
const COLD = "0 0 0 3px rgba(100,116,139,.95), 0 0 24px 10px rgba(71,85,105,.8)";
const CLEAR = "0 0 0 0 rgba(0,0,0,0)";
const signed = (value: number): string => value < 0 ? `−${-value}` : `+${value}`;

function permanentElement(id: number, incarnation: number): HTMLElement | null {
  const direct = document.querySelector<HTMLElement>(`[data-permanent-card][data-object-id="${id}"]`);
  // A stale direct representative must not fall through to its own grouped token.
  if (direct) return direct.dataset.objectIncarnation === String(incarnation) ? direct : null;
  return document.querySelector<HTMLElement>(`[data-permanent-card][data-grouped-occurrences~="${id}:${incarnation}"]`);
}

/** Endpoint readings are immutable; only the supplied occurrence's lifetime is live. */
export const presentPowerToughnessChanged: Choreography = (effect, context) => {
  if (effect.event.type !== "PowerToughnessChanged") return;
  const { object_id: id, incarnation, kind, power_delta, toughness_delta } = effect.event.data;
  const parent = context.presentationLifetime;
  if (parent?.aborted || kind !== "BoundaryPresentation" || incarnation === undefined
      || !Number.isSafeInteger(incarnation) || incarnation < 0
      || !Number.isSafeInteger(id) || id < 0) return;
  const occurrenceIsLive = () => {
    const object = useGameStore.getState().gameState?.objects[id];
    return object !== undefined && (object.incarnation ?? 0) === incarnation
      && object.zone === "Battlefield" && object.phase_status?.status !== "PhasedOut";
  };
  if (!occurrenceIsLive()) return;
  const card = permanentElement(id, incarnation);
  if (!card || typeof card.animate !== "function") return;
  const label = document.createElement("span");
  if (typeof label.animate !== "function") return;
  const rect = card.getBoundingClientRect();
  const decreases = power_delta + toughness_delta < 0;
  label.textContent = `${signed(power_delta)}/${signed(toughness_delta)}`;
  label.setAttribute("data-pt-float", "");
  label.setAttribute("aria-hidden", "true");
  Object.assign(label.style, {
    position: "fixed", left: `${rect.left + rect.width / 2}px`, top: `${rect.top}px`,
    transform: "translate(-50%, -50%)", font: "700 28px system-ui, sans-serif",
    color: decreases ? "#fb7185" : "#4ade80", textShadow: "0 0 4px #000, 0 2px 6px rgba(0,0,0,.9)",
    pointerEvents: "none", whiteSpace: "nowrap", zIndex: "60",
  });
  const still = context.reduceMotion === true || context.vfxQuality === "minimal";
  const duration = context.owningStepMs > 0
    ? Math.max(120, PT_GLOW_MS * context.pace * effect.duration / PT_GLOW_STEP_MS)
    : 120;

  // One local owner for both handles; finishing the halo does not release the float's fences.
  const handles = new Set<Animation>();
  let retired = false;
  let unsubscribe: (() => void) | undefined;
  let observer: MutationObserver | undefined;
  const detach = () => {
    unsubscribe?.();
    unsubscribe = undefined;
    observer?.disconnect();
    observer = undefined;
    parent?.removeEventListener("abort", retire);
    label.remove();
  };
  const retire = () => {
    if (retired) return;
    retired = true;
    for (const handle of handles) {
      handle.onfinish = null;
      handle.oncancel = null;
      handle.cancel();
    }
    handles.clear();
    detach();
  };
  const own = (handle: Animation, dispose?: () => void) => {
    handles.add(handle);
    const finish = () => {
      if (!handles.delete(handle)) return;
      handle.onfinish = null;
      handle.oncancel = null;
      dispose?.();
      if (handles.size === 0) {
        retired = true;
        detach();
      }
    };
    handle.onfinish = finish;
    handle.oncancel = finish;
  };
  const validate = () => {
    if (!occurrenceIsLive() || !card.isConnected || permanentElement(id, incarnation) !== card) retire();
  };
  document.body.appendChild(label);
  const rise = still ? 0 : 50;
  own(label.animate([
    { translate: "0 0", opacity: 1 },
    { translate: `0 ${-rise * 0.85}px`, opacity: 1, offset: 0.6 },
    { translate: `0 ${-rise}px`, opacity: 0 },
  ], { duration: duration * 900 / PT_GLOW_MS, easing: "ease-out", fill: "forwards" }), () => label.remove());
  if (still) {
    const outline = decreases ? "2px solid rgba(100,116,139,.85)" : "2px solid rgba(251,191,36,.85)";
    own(card.animate([{ outline }, { outline }], { duration }));
  } else {
    own(card.animate([{ boxShadow: CLEAR }, { boxShadow: decreases ? COLD : WARM }, { boxShadow: CLEAR }],
      { duration, easing: "ease-out" }));
  }
  unsubscribe = useGameStore.subscribe(validate);
  observer = new MutationObserver(validate);
  observer.observe(document.body, {
    subtree: true, childList: true, attributes: true,
    attributeFilter: ["data-permanent-card", "data-object-id", "data-object-incarnation", "data-grouped-occurrences"],
  });
  parent?.addEventListener("abort", retire, { once: true });
  if (parent?.aborted) retire();
  else validate();
};
