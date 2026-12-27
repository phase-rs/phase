import { useSyncExternalStore } from "react";
import type { ObjectId } from "../adapter/types.ts";
import { getSeatColor } from "../hooks/useSeatColor.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { skipsDrawMotion, subscribeDrawMotion } from "./cardFlightTiming.ts";

const glows = new Map<ObjectId, {
  key: number; controller: number; incarnation: number | undefined;
  style: { color: string; animationDuration: string };
  start: (node: HTMLSpanElement | null) => void;
}>();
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
  if (glows.size) { glows.clear(); notify(); }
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
      glows.delete(id);
      changed = true;
    }
  }
  const reports = next.presentedEvents;
  if (reports && reports !== previous.presentedEvents) {
    const multiplier = pace();
    if (multiplier) for (const event of reports) {
      if (event.type !== "ControllerChanged" || glows.has(event.data.object_id)) continue;
      const id = event.data.object_id;
      const before = previous.gameState?.objects[id], after = next.gameState?.objects[id];
      if (before?.zone !== "Battlefield" || after?.zone !== "Battlefield" || before.incarnation !== after.incarnation || before.controller === after.controller) continue;
      const at = performance.now(), duration = 450 * multiplier;
      const glow = {
        key: ++glowSequence, controller: after.controller, incarnation: after.incarnation,
        style: { color: getSeatColor(after.controller, next.gameState?.seat_order), animationDuration: `${duration}ms` },
        start(node: HTMLSpanElement | null) {
          if (node) node.style.animationDelay = `${at - performance.now()}ms`;
        },
      };
      glows.set(id, glow);
      changed = true;
      window.setTimeout(() => { if (glows.get(id) === glow) { glows.delete(id); notify(); } }, Math.ceil(duration));
    }
  }
  if (changed) notify();
});

export function useControlGlow(id: ObjectId | undefined) {
  return useSyncExternalStore(subscribe, () => id === undefined ? undefined : glows.get(id));
}
