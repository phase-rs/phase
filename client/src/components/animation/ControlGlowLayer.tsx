import { useLayoutEffect, useRef, useState } from "react";

import type { GameEvent, GameState, ObjectId } from "../../adapter/types.ts";
import { skipsDrawMotion, subscribeDrawMotion } from "../../animation/cardFlightTiming.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { scrollportClip, visibleCardFraction } from "../../utils/visibleRect.ts";
import { coveredSeats } from "../board/seatActivation.ts";
import { ownPermanentSurface } from "./cardVfx/cardAnchors.ts";

type Publication = { events: ReadonlySet<GameEvent>; before: GameState; after: GameState };
type Glow = { node: HTMLElement; controller: number; incarnation: number | undefined; stop: () => void };

function glowPace() {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  return document.hidden || skipsDrawMotion() ? 0 : animationSpeedMultiplier * pacingMultipliers.effects;
}

/** The receipt starts the glow on the live tile, without joining its layout animation. */
export function ControlGlowLayer() {
  const events = useGameStore((s) => s.presentedEvents);
  const pending = useRef<Publication | null>(null);
  const [glows] = useState(() => new Map<ObjectId, Glow>());

  useLayoutEffect(() => {
    const clear = (event?: Event) => {
      for (const glow of glows.values()) if (event?.type !== "scroll" || (event.target instanceof Node && event.target.contains(glow.node))) glow.stop();
    };
    const unsubscribeGame = useGameStore.subscribe((next, previous) => {
      if (next.gameSessionGeneration !== previous.gameSessionGeneration || next.rewindCount !== previous.rewindCount
        || next.pendingUndoId !== previous.pendingUndoId) {
        pending.current = null;
        clear();
        return;
      }
      if (next.presentedEvents !== previous.presentedEvents) {
        pending.current = next.presentedEvents && previous.gameState && next.gameState && next.pendingUndoId === null && glowPace() > 0
          ? { events: next.presentedEvents, before: previous.gameState, after: next.gameState } : null;
      }
      for (const [id, glow] of glows) {
        const object = next.gameState?.objects[id];
        if (!glow.node.isConnected || object?.zone !== "Battlefield" || object.controller !== glow.controller || object.incarnation !== glow.incarnation) glow.stop();
      }
    });
    document.addEventListener("battlefield-drawer-open", clear);
    window.addEventListener("scroll", clear, true);
    window.addEventListener("resize", clear);
    const stopIfStill = () => {
      if (glowPace() > 0) return;
      pending.current = null;
      clear();
    };
    const unsubscribePreferences = usePreferencesStore.subscribe(stopIfStill);
    const unsubscribeMotion = subscribeDrawMotion(stopIfStill);
    document.addEventListener("visibilitychange", stopIfStill);
    return () => {
      document.removeEventListener("battlefield-drawer-open", clear);
      window.removeEventListener("scroll", clear, true);
      window.removeEventListener("resize", clear);
      unsubscribeGame();
      unsubscribePreferences();
      unsubscribeMotion();
      document.removeEventListener("visibilitychange", stopIfStill);
      clear();
    };
  }, [glows]);

  useLayoutEffect(() => {
    const publication = pending.current;
    if (!events || publication?.events !== events) return;
    pending.current = null;
    const { before, after } = publication;
    const pace = glowPace();
    // The drawer is modal, even when the board still draws a second copy behind it.
    if (!(pace > 0) || document.querySelector("[data-battlefield-drawer]")) return;

    const controllers = new Map<ObjectId, number | null>();
    for (const event of events) {
      if (event.type !== "ControllerChanged") continue;
      const { object_id: id, old_controller, new_controller } = event.data;
      const last = controllers.get(id);
      controllers.set(id, (last === undefined ? before.objects[id]?.controller : last) === old_controller ? new_controller : null);
    }
    const covered = controllers.size ? coveredSeats() : undefined;
    for (const [id, controller] of controllers) {
      const previous = before.objects[id];
      const object = after.objects[id];
      // Only a transfer of the same settled permanent, not a new incarnation.
      if (previous?.zone !== "Battlefield" || object?.zone !== "Battlefield" || object.controller !== controller
        || previous.controller === controller || object.incarnation !== previous.incarnation || glows.has(id)) continue;
      const tile = ownPermanentSurface(id);
      // No effects on an attachment peek or a pile standing for several cards.
      if (!tile || tile.matches('[data-grouped-ids], [data-permanent-count-anchor="pile"]')
        || tile.closest("[data-attach-peek], [data-staggered-group], [data-seat-held]") || getComputedStyle(tile).visibility === "hidden"
        || covered?.some(({ content }) => content.contains(tile))
        || visibleCardFraction(tile.getBoundingClientRect(), scrollportClip(tile)) !== 1) continue;
      const glow = document.createElement("span");
      glow.className = "control-reported-glow";
      glow.setAttribute("aria-hidden", "true");
      glow.style.color = getSeatColor(controller, after.seat_order);
      tile.append(glow);
      const animation = glow.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 450 * pace, easing: "ease-out", fill: "both" });
      const stop = () => {
        animation.onfinish = null;
        animation.cancel();
        glow.remove();
        glows.delete(id);
      };
      glows.set(id, { node: glow, controller, incarnation: object.incarnation, stop });
      animation.onfinish = stop;
    }
  }, [events, glows]);
  return null;
}
