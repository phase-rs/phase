import { useLayoutEffect, useRef, useState } from "react";

import type { GameEvent, ObjectId } from "../../adapter/types.ts";
import { skipsDrawMotion, subscribeDrawMotion } from "../../animation/cardFlightTiming.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { CARD_SCROLLPORTS, visibleRect } from "../../utils/visibleRect.ts";
import { onScreen, ownPermanentSurface } from "./cardVfx/cardAnchors.ts";

type ControlChange = Extract<GameEvent, { type: "ControllerChanged" }>["data"];
type Glow = { tile: HTMLElement; controller: number; incarnation: number; stop: () => void };

function glowPace() {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  return document.hidden || skipsDrawMotion() ? 0 : animationSpeedMultiplier * pacingMultipliers.effects;
}

/** The receipt starts the glow on the live tile, without joining its layout animation. */
export function ControlGlowLayer() {
  const events = useGameStore((s) => s.presentedEvents);
  const seen = useRef(events);
  const [glows] = useState(() => new Map<ObjectId, Glow>());

  useLayoutEffect(() => {
    const clear = () => { for (const glow of glows.values()) glow.stop(); };
    const unsubscribeGame = useGameStore.subscribe((next, previous) => {
      if (next.gameSessionGeneration !== previous.gameSessionGeneration || next.rewindCount !== previous.rewindCount
        || next.pendingUndoId !== previous.pendingUndoId) {
        seen.current = next.presentedEvents;
        clear();
        return;
      }
      if (next.presentedEvents !== previous.presentedEvents && next.presentedEvents && !(glowPace() > 0)) {
        seen.current = next.presentedEvents;
      }
      for (const [id, glow] of glows) {
        const object = next.gameState?.objects[id];
        if (!glow.tile.isConnected || object?.zone !== "Battlefield" || object.controller !== glow.controller
          || (object.incarnation ?? 0) !== glow.incarnation) glow.stop();
      }
    });
    const stopIfStill = () => { if (!(glowPace() > 0)) clear(); };
    const unsubscribePreferences = usePreferencesStore.subscribe(stopIfStill);
    const unsubscribeMotion = subscribeDrawMotion(stopIfStill);
    document.addEventListener("visibilitychange", stopIfStill);
    return () => {
      unsubscribeGame();
      unsubscribePreferences();
      unsubscribeMotion();
      document.removeEventListener("visibilitychange", stopIfStill);
      clear();
    };
  }, [glows]);

  useLayoutEffect(() => {
    const { gameState, pendingUndoId, presentedEvents } = useGameStore.getState();
    if (events === seen.current || events !== presentedEvents) return;
    seen.current = events;
    const pace = glowPace();
    if (!events || !gameState || pendingUndoId !== null || !(pace > 0)) return;

    // Several changes of the same object in one snapshot have no separate tiles to show.
    const changes = new Map<ObjectId, ControlChange | null>();
    for (const event of events) if (event.type === "ControllerChanged") {
      const id = event.data.object_id;
      changes.set(id, changes.has(id) ? null : event.data);
    }
    if (!changes.size) return;
    for (const event of events) if (event.type === "ZoneChanged") changes.delete(event.data.object_id);

    for (const [id, change] of changes) {
      if (!change || change.old_controller === change.new_controller) continue;
      const object = gameState.objects[id];
      if (object?.zone !== "Battlefield" || object.controller !== change.new_controller) continue;
      const tile = ownPermanentSurface(id);
      // A pile highlight would read as a change to the whole pile, not this member.
      if (!tile || !tile.closest(`[data-play-surface="${change.new_controller}"]`)
        || tile.matches('[data-grouped-ids], [data-permanent-count-anchor="pile"]')
        || tile.closest("[data-staggered-group]") || getComputedStyle(tile).visibility === "hidden"
        || !onScreen(tile) || typeof tile.animate !== "function") continue;
      const clip = visibleRect(tile, undefined, undefined, CARD_SCROLLPORTS);
      if (clip.width <= 0 || clip.height <= 0) continue;

      glows.get(id)?.stop();
      const glow = document.createElement("span");
      glow.className = "control-reported-glow";
      glow.setAttribute("aria-hidden", "true");
      glow.style.color = getSeatColor(change.new_controller, gameState.seat_order);
      tile.append(glow);
      const animation = glow.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 450 * pace, easing: "ease-out", fill: "both" });
      const stop = () => {
        animation.onfinish = null;
        animation.cancel();
        glow.remove();
        glows.delete(id);
      };
      glows.set(id, { tile, controller: change.new_controller, incarnation: object.incarnation ?? 0, stop });
      animation.onfinish = stop;
    }
  }, [events, glows]);
  return null;
}
