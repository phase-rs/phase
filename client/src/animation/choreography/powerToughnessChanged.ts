import { useGameStore } from "../../stores/gameStore.ts";
import { PT_GLOW_MS, PT_GLOW_STEP_MS, type StepEffect } from "../types.ts";
import type { ChoreographyContext } from "../presenters/types.ts";

const WARM = "0 0 0 3px rgba(251,191,36,.95), 0 0 24px 10px rgba(251,191,36,.8)";
const COLD = "0 0 0 3px rgba(100,116,139,.95), 0 0 24px 10px rgba(71,85,105,.8)";
const CLEAR = "0 0 0 0 rgba(0,0,0,0)";
const signed = (value: number): string => value < 0 ? `−${-value}` : `+${value}`;
/** One row is a little taller than the 28px number. */
const PT_LABEL_ROW_PX = 32;
const OBSERVED_ATTRIBUTES = ["data-permanent-card", "data-object-id", "data-object-incarnation", "data-grouped-occurrences"];

function occurrenceIsLive(id: number, incarnation: number): boolean {
  const object = useGameStore.getState().gameState?.objects[id];
  return object !== undefined && (object.incarnation ?? 0) === incarnation
    && object.zone === "Battlefield" && object.phase_status?.status !== "PhasedOut";
}

/** One document scan that resolves any number of occurrences to their rendered cards (direct card first, then stack). */
interface CardIndex {
  direct: Map<string, HTMLElement>;
  grouped: Map<string, HTMLElement>;
  rects: Map<HTMLElement, DOMRect>;
}
function indexCards(measure: boolean): CardIndex {
  const direct = new Map<string, HTMLElement>();
  const grouped = new Map<string, HTMLElement>();
  const rects = new Map<HTMLElement, DOMRect>();
  for (const element of document.querySelectorAll<HTMLElement>("[data-permanent-card]")) {
    // Every card is measured here, before any number is added, so one layout serves the whole step.
    if (measure) rects.set(element, element.getBoundingClientRect());
    const id = element.dataset.objectId;
    if (id !== undefined && !direct.has(id)) direct.set(id, element);
    for (const occurrence of (element.dataset.groupedOccurrences ?? "").split(/\s+/)) {
      if (occurrence && !grouped.has(occurrence)) grouped.set(occurrence, element);
    }
  }
  return { direct, grouped, rects };
}
function resolve(index: CardIndex, id: number, incarnation: number): HTMLElement | null {
  const direct = index.direct.get(String(id));
  if (direct) return direct.dataset.objectIncarnation === String(incarnation) ? direct : null;
  return index.grouped.get(`${id}:${incarnation}`) ?? null;
}

/**
 * A glow is one number plus one halo on one rendered card. Equal changes on the same card in the same step (a stack of
 * identical tokens) share a glow that stays live while any of its occurrences does.
 */
interface Glow {
  readonly card: HTMLElement;
  readonly label: string;
  readonly parent: AbortSignal | undefined;
  readonly step: unknown;
  readonly frameTime: AnimationTimeline["currentTime"] | undefined;
  /** Row index on the card, counted down from the top. */
  readonly slot: number;
  /** Occurrences that are still live objects. The number lives on while any of them does, wherever it is rendered. */
  readonly occurrences: Set<string>;
  /** True while a live occurrence is still rendered by `card`; the halo belongs to that element. */
  onCard(index: CardIndex): boolean;
  /** Ends the halo only; the number keeps rising in the fixed layer. */
  releaseHalo(): void;
  retire(): void;
}
// A step presents all its readings in one synchronous run, so one document scan serves all of them.
let stepIndex: { step: unknown; index: CardIndex } | undefined;
function permanentElement(step: unknown, id: number, incarnation: number): HTMLElement | null {
  if (stepIndex !== undefined && stepIndex.step === step) return resolve(stepIndex.index, id, incarnation);
  const fresh = { step, index: indexCards(true) };
  stepIndex = fresh;
  queueMicrotask(() => { stepIndex = undefined; });
  return resolve(fresh.index, id, incarnation);
}

const glows = new Set<Glow>();
const byCard = new Map<HTMLElement, Map<string, Glow>>();
let unsubscribe: (() => void) | undefined;
let observer: MutationObserver | undefined;
let layer: HTMLElement | undefined;

function floatLayer(): HTMLElement {
  if (layer?.isConnected) return layer;
  layer = document.createElement("div");
  layer.setAttribute("data-pt-float-layer", "");
  // Contained, so adding or removing a number cannot dirty the layout of the cards measured next to it.
  Object.assign(layer.style, { position: "fixed", inset: "0", pointerEvents: "none", contain: "layout style", zIndex: "60" });
  document.body.appendChild(layer);
  return layer;
}
const isOwnNode = (node: Node): boolean => node instanceof Element
  && (node.hasAttribute("data-pt-float") || node.hasAttribute("data-pt-float-layer"));

function validateAll(): void {
  if (glows.size === 0) return;
  const index = indexCards(false);
  for (const glow of [...glows]) {
    for (const occurrence of [...glow.occurrences]) {
      const [id, incarnation] = occurrence.split(":").map(Number);
      // The number is in the fixed layer and needs no card: only the object's own death or phasing ends it.
      if (!occurrenceIsLive(id, incarnation)) glow.occurrences.delete(occurrence);
    }
    if (glow.occurrences.size === 0) glow.retire();
    else if (!glow.onCard(index)) glow.releaseHalo();
  }
}
function acquireWatch(): void {
  if (observer) return;
  unsubscribe = useGameStore.subscribe(validateAll);
  observer = new MutationObserver(records => {
    // The glows add and remove their own numbers; those must not wake every other glow.
    const foreign = records.some(record => record.type === "attributes"
      || [...record.addedNodes, ...record.removedNodes].some(node => !isOwnNode(node)));
    if (foreign) validateAll();
  });
  observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: OBSERVED_ATTRIBUTES });
}
function releaseWatch(): void {
  if (glows.size > 0) return;
  unsubscribe?.();
  unsubscribe = undefined;
  observer?.disconnect();
  observer = undefined;
}

/** Endpoint readings are immutable; only the supplied occurrence's lifetime is live. */
export const presentPowerToughnessChanged = (
  effect: StepEffect,
  context: Pick<ChoreographyContext, "presentationLifetime" | "stepEffects" | "owningStepMs" | "pace" | "reduceMotion" | "vfxQuality">,
): void => {
  if (effect.event.type !== "PowerToughnessChanged") return;
  const { object_id: id, incarnation, kind, power_delta, toughness_delta } = effect.event.data;
  const parent = context.presentationLifetime;
  if (parent?.aborted || kind !== "BoundaryPresentation" || incarnation === undefined
      || !Number.isSafeInteger(incarnation) || incarnation < 0
      || !Number.isSafeInteger(id) || id < 0) return;
  if (!occurrenceIsLive(id, incarnation)) return;
  const card = permanentElement(context.stepEffects, id, incarnation);
  if (!card || typeof card.animate !== "function") return;
  const text = `${signed(power_delta)}/${signed(toughness_delta)}`;
  const occurrence = `${id}:${incarnation}`;
  const existing = byCard.get(card)?.get(text);
  // The same occurrence read twice in one step is two separate pumps, so only other tokens of the stack merge.
  if (existing && existing.parent === parent && existing.step === context.stepEffects
      && !existing.occurrences.has(occurrence)) {
    existing.occurrences.add(occurrence);
    return;
  }
  const label = document.createElement("span");
  if (typeof label.animate !== "function") return;
  const rect = stepIndex?.step === context.stepEffects
    ? stepIndex.index.rects.get(card) ?? card.getBoundingClientRect()
    : card.getBoundingClientRect();
  const still = context.reduceMotion === true || context.vfxQuality === "minimal";
  // Separate steps can start together when a folded attachment settles an older flight.
  const frameTime = document.timeline?.currentTime;
  const taken = new Set<number>();
  for (const sibling of glows) {
    if (sibling.card !== card) continue;
    if (still || sibling.step === context.stepEffects
      || (parent && sibling.parent === parent && sibling.frameTime === frameTime)) taken.add(sibling.slot);
  }
  let slot = 0;
  while (taken.has(slot)) slot++;
  const decreases = power_delta + toughness_delta < 0;
  label.textContent = text;
  label.setAttribute("data-pt-float", "");
  label.setAttribute("aria-hidden", "true");
  Object.assign(label.style, {
    position: "fixed", left: `${rect.left + rect.width / 2}px`, top: `${rect.top + slot * PT_LABEL_ROW_PX}px`,
    transform: "translate(-50%, -50%)", font: "700 28px system-ui, sans-serif",
    color: decreases ? "#fb7185" : "#4ade80", textShadow: "0 0 4px #000, 0 2px 6px rgba(0,0,0,.9)",
    pointerEvents: "none", whiteSpace: "nowrap", zIndex: "60",
  });
  const duration = context.owningStepMs > 0
    ? Math.max(120, PT_GLOW_MS * context.pace * effect.duration / PT_GLOW_STEP_MS)
    : 120;

  // One local owner for both handles; finishing the halo does not release the float's fences.
  const handles = new Set<Animation>();
  let retired = false;
  let halo: Animation | undefined;
  const glow: Glow = {
    card, label: text, parent, step: context.stepEffects, frameTime, slot, occurrences: new Set([occurrence]),
    onCard: index => card.isConnected && [...glow.occurrences].some(entry => {
      const [entryId, entryIncarnation] = entry.split(":").map(Number);
      return resolve(index, entryId, entryIncarnation) === card;
    }),
    releaseHalo: () => releaseHalo(),
    retire: () => retire(),
  };
  const detach = () => {
    glows.delete(glow);
    const sameCard = byCard.get(card);
    if (sameCard?.get(text) === glow) {
      sameCard.delete(text);
      if (sameCard.size === 0) byCard.delete(card);
    }
    parent?.removeEventListener("abort", retire);
    label.remove();
    releaseWatch();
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
  const releaseHalo = () => {
    if (!halo || !handles.delete(halo)) return;
    halo.onfinish = null;
    halo.oncancel = null;
    halo.cancel();
    halo = undefined;
    if (handles.size === 0) {
      retired = true;
      detach();
    }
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
  floatLayer().appendChild(label);
  const rise = still ? 0 : 50;
  own(label.animate([
    { translate: "0 0", opacity: 1 },
    { translate: `0 ${-rise * 0.85}px`, opacity: 1, offset: 0.6 },
    { translate: `0 ${-rise}px`, opacity: 0 },
  ], { duration: duration * 900 / PT_GLOW_MS, easing: "ease-out", fill: "forwards" }), () => label.remove());
  if (still) {
    const outline = decreases ? "2px solid rgba(100,116,139,.85)" : "2px solid rgba(251,191,36,.85)";
    own(halo = card.animate([{ outline }, { outline }], { duration }));
  } else {
    own(halo = card.animate([{ boxShadow: CLEAR }, { boxShadow: decreases ? COLD : WARM }, { boxShadow: CLEAR }],
      { duration, easing: "ease-out" }));
  }
  glows.add(glow);
  let sameCard = byCard.get(card);
  if (!sameCard) byCard.set(card, sameCard = new Map());
  sameCard.set(text, glow);
  acquireWatch();
  parent?.addEventListener("abort", retire, { once: true });
  if (parent?.aborted) retire();
};
