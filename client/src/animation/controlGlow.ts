import { useSyncExternalStore } from "react";
import type { ObjectId } from "../adapter/types.ts";
import { getSeatColor } from "../hooks/useSeatColor.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { skipsDrawMotion, subscribeDrawMotion } from "./cardFlightTiming.ts";
import { liftTileParts } from "./cardTurn.ts";

const MUTATE_GOLD = "#ffd66e";

const glows = new Map<ObjectId, {
  key: number; controller: number; incarnation: number | undefined;
  style: { color: string; animationDuration: string };
  start: (node: HTMLSpanElement | null) => void | (() => void);
  stopCopies: () => void;
}>();
const copyGlow = new WeakMap<Element, (copy: HTMLElement) => void>();
let glowSequence = 0;
const listeners = new Set<() => void>();
const notify = () => listeners.forEach((listener) => listener());
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}
function pace() {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  return document.hidden || skipsDrawMotion() ? 0 : animationSpeedMultiplier * pacingMultipliers.effects;
}
function clear() {
  if (!glows.size) return;
  for (const glow of glows.values()) glow.stopCopies();
  glows.clear();
  notify();
}
const clearWhenStill = () => { if (!pace()) clear(); };
usePreferencesStore.subscribe(clearWhenStill);
subscribeDrawMotion(clearWhenStill);
document.addEventListener("visibilitychange", clearWhenStill);

useGameStore.subscribe((next, previous) => {
  if (next.gameSessionGeneration !== previous.gameSessionGeneration || next.rewindCount !== previous.rewindCount || next.pendingUndoId !== null) return clear();
  let changed = false;
  for (const [id, glow] of glows) {
    const obj = next.gameState?.objects[id];
    if (obj?.zone !== "Battlefield" || obj.controller !== glow.controller || obj.incarnation !== glow.incarnation) {
      glow.stopCopies();
      glows.delete(id);
      changed = true;
    }
  }
  const reports = next.presentedEvents;
  if (reports && reports !== previous.presentedEvents) {
    const multiplier = pace();
    if (multiplier) for (const event of reports) {
      if (event.type !== "ControllerChanged" && event.type !== "Mutated") continue;
      // A mutate merge (CR 702.140c): the surviving creature glows gold and pulses once.
      const mutated = event.type === "Mutated";
      const id = event.type === "Mutated" ? event.data.merged_id : event.data.object_id;
      // A later merge takes over from a running glow; a control report does not.
      if (mutated) glows.get(id)?.stopCopies();
      else if (glows.has(id)) continue;
      const before = previous.gameState?.objects[id], after = next.gameState?.objects[id];
      if (before?.zone !== "Battlefield" || after?.zone !== "Battlefield" || before.incarnation !== after.incarnation || (!mutated && before.controller === after.controller)) continue;
      const at = performance.now(), duration = 450 * multiplier;
      const startTime = document.timeline?.currentTime;
      let copies: Set<HTMLElement> | undefined;
      const setPhase = (node: HTMLElement) => {
        // Pin every mount to the report's timeline tick, not its own first paint.
        const animation = node.getAnimations?.()[0];
        if (animation && typeof startTime === "number") animation.startTime = startTime;
        else node.style.animationDelay = `${at - performance.now()}ms`;
      };
      const carry = (copy: HTMLElement): void => {
        if (glows.get(id) !== glow) return copy.remove();
        setPhase(copy);
        (copies ??= new Set()).add(copy);
      };
      const glow = {
        key: ++glowSequence, controller: after.controller, incarnation: after.incarnation,
        style: { color: mutated ? MUTATE_GOLD : getSeatColor(after.controller, next.gameState?.seat_order), animationDuration: `${duration}ms` },
        start(node: HTMLSpanElement | null) {
          if (!node) return;
          setPhase(node);
          copyGlow.set(node, carry);
          const lift = mutated && node.parentElement ? liftTileParts(node.parentElement, duration) : [];
          if (typeof startTime === "number") for (const animation of lift) animation.startTime = startTime;
          return () => lift.forEach((animation) => animation.cancel());
        },
        stopCopies() { copies?.forEach((copy) => copy.remove()); copies = undefined; },
      };
      glows.set(id, glow);
      changed = true;
      window.setTimeout(() => {
        if (glows.get(id) === glow) { glow.stopCopies(); glows.delete(id); notify(); }
      }, Math.ceil(duration));
    }
  }
  if (changed) notify();
});

/** A seat picture keeps the live pulse's clock, but not its React lifetime. */
export function carryControlGlow(live: Element, copy: Element) {
  const carry = copyGlow.get(live);
  if (carry && copy instanceof HTMLElement) carry(copy);
}

export function useControlGlow(id: ObjectId | undefined) {
  return useSyncExternalStore(subscribe, () => id === undefined ? undefined : glows.get(id));
}
