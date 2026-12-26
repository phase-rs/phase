import { useLayoutEffect, useRef } from "react";

import type { GameState, ObjectId, PlayerId } from "../../adapter/types.ts";
import { subscribeDrawMotion } from "../../animation/cardFlightTiming.ts";
import {
  CROSS_GLOW_MS,
  CROSS_MS,
  CROSS_PICTURE_WAIT_MS,
  copyPileMember,
  crossFrame,
  CROSSING_ATTRIBUTE,
  crossPace,
  glided,
  paintedOpacity,
  pictured,
  pictureOf,
  readPicture,
  STILL_ATTRIBUTE,
  tilePose,
  type CardPicture,
} from "../../animation/controlCross.ts";
import { GAME_Z } from "../../constants/ui.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { permanentSurface, type CardPose } from "./cardVfx/cardAnchors.ts";

/** The most cards one update lets cross; the rest only glow. */
const MAX_FLIGHTS = 6;
let nextCrossing = 0;

/** A permanent this update moves to another player. */
interface Change {
  id: ObjectId;
  incarnation: number;
  controller: PlayerId;
}

/** With what its tile showed before the board repainted, if it was on screen. */
interface SourcePicture {
  pose: CardPose;
  picture: CardPicture;
  pictured: boolean;
}

interface Departure extends Change {
  from: (SourcePicture & { members: ObjectId[] }) | null;
}

/**
 * The ids of everything attached to a permanent. Read from the game, not the tile: the board mounts
 * only some of a stack of attachments, and unfolds the rest when the card is picked.
 */
function attachedIds(state: GameState | null, id: ObjectId): string {
  return [...(state?.objects[id]?.attachments ?? [])]
    .map((attached) => `${attached}(${attachedIds(state, attached)})`)
    .sort()
    .join(" ");
}

/**
 * Whether a tile stands for cards that did not change controller in this
 * update. Only then may it stay painted: a pile whose every member crossed is
 * what the flying copy stands for.
 */
function standsForOthers(tile: HTMLElement, crossed: ReadonlySet<ObjectId>): boolean {
  return (tile.dataset.groupedIds ?? "").trim().split(/\s+/).filter(Boolean)
    .some((id) => !crossed.has(Number(id)));
}

interface Effect extends Change {
  /** Ends it, finished or not: the tile shows the card. */
  end: () => void;
}

interface FlightFrame {
  prepare?: () => void;
  read: () => () => void;
}

type DrawFlight = (now: number) => FlightFrame;

/**
 * Plays a change of control after the update commits. The real tile already
 * stands on its new side and stays unpainted while a copy crosses to it.
 */
export function ControlCrossLayer() {
  const events = useGameStore((s) => s.events);
  const start = useRef<() => void>(() => {});

  useLayoutEffect(() => {
    const running = new Map<ObjectId, Effect>();
    const stillHolders = new Map<HTMLElement, number>();
    let departures: Departure[] = [];
    const drawing = new Set<DrawFlight>();
    let frame: number | undefined;

    // Resolve the live tiles, stop their glide and sample their paint in
    // batches. A flight must not invalidate layout for the next flight's read.
    const drawBatch = (draws: Iterable<DrawFlight>, now: number) => {
      const work = Array.from(draws, (draw) => draw(now));
      work.forEach(({ prepare }) => prepare?.());
      const paint = work.map(({ read }) => read());
      paint.forEach((write) => write());
    };
    const queueFrame = () => {
      if (frame !== undefined || drawing.size === 0) return;
      frame = requestAnimationFrame((now) => {
        frame = undefined;
        drawBatch(drawing, now);
        queueFrame();
      });
    };

    const endAll = () => {
      departures = [];
      for (const effect of [...running.values()]) effect.end();
    };

    const glow = (change: Change, tile: HTMLElement, pace: number) => {
      const color = getSeatColor(change.controller, useGameStore.getState().gameState?.seat_order);
      const ring = document.createElement("div");
      ring.dataset.controlGlow = "";
      ring.setAttribute("aria-hidden", "true");
      ring.style.cssText = "position:absolute;inset:-3px;border-radius:8px;z-index:12;pointer-events:none;"
        + `box-shadow:0 0 0 3px ${color},0 0 30px 10px ${color}`;
      tile.append(ring);
      const fade = ring.animate([{ opacity: 1 }, { opacity: 0 }], {
        duration: CROSS_GLOW_MS * pace, easing: "ease-out", fill: "forwards",
      });
      const effect: Effect = {
        ...change,
        end: () => {
          fade.cancel();
          ring.remove();
          if (running.get(change.id) === effect) running.delete(change.id);
        },
      };
      fade.onfinish = effect.end;
      running.set(change.id, effect);
    };

    const cross = (change: Change, from: SourcePicture, pace: number,
      crossed: ReadonlySet<ObjectId>, began: number): DrawFlight => {
      const layer = document.createElement("div");
      layer.dataset.controlCross = String(change.id);
      layer.setAttribute("aria-hidden", "true");
      layer.setAttribute("inert", "");
      layer.style.cssText = `position:fixed;inset:0;pointer-events:none;z-index:${GAME_Z.boardOverlay}`;
      const card = document.createElement("div");
      card.style.cssText = "position:absolute;left:0;top:0";
      let picture = from.picture;
      card.append(picture.element);
      layer.append(card);

      let held: HTMLElement | null = null;
      let repictured = false;
      /** What the card wears once this update is in: only a later change of it cuts the flight. */
      const attached = attachedIds(useGameStore.getState().gameState, change.id);
      /** How strongly the new tile painted last frame, and for how many frames in a row. */
      let seen: number | undefined;
      let still = 0;
      const duration = CROSS_MS * pace;
      const veil = String(++nextCrossing);
      const veiled = `[${CROSSING_ATTRIBUTE}="${veil}"]`;
      const unveil = (tile: HTMLElement | null) => {
        if (tile?.getAttribute(CROSSING_ATTRIBUTE) === veil) tile.removeAttribute(CROSSING_ATTRIBUTE);
      };
      let pressed = false;
      const removeFlight = () => {
        // A held seat can still show a picture of the tile after it has moved or been rebuilt.
        for (const copy of document.querySelectorAll(`[data-seat-hold] ${veiled}`)) {
          copy.removeAttribute(CROSSING_ATTRIBUTE);
        }
        window.removeEventListener("pointerdown", onPress, true);
        layer.remove();
      };
      /** Gives the tile back to the board. */
      const release = () => {
        if (!held) return;
        unveil(held);
        const holders = stillHolders.get(held)!;
        if (holders === 1) {
          stillHolders.delete(held);
          held.removeAttribute(STILL_ATTRIBUTE);
        } else {
          stillHolders.set(held, holders - 1);
        }
        held = null;
      };
      const effect: Effect = {
        ...change,
        end: () => {
          drawing.delete(draw);
          if (drawing.size === 0 && frame !== undefined) {
            cancelAnimationFrame(frame);
            frame = undefined;
          }
          release();
          if (!pressed) removeFlight();
          if (running.get(change.id) === effect) running.delete(change.id);
        },
      };
      const onPress = (event: PointerEvent) => {
        const target = event.target;
        if (!(target instanceof Element) || !(held?.contains(target) || target.closest(veiled))) return;
        pressed = true;
        unveil(held);
        removeFlight();
      };
      window.addEventListener("pointerdown", onPress, true);
      running.set(change.id, effect);

      const draw: DrawFlight = (now) => {
        const current = permanentSurface(change.id);
        // An attachment that left or moved no longer matches the picture in flight.
        if (!current || attachedIds(useGameStore.getState().gameState, change.id) !== attached) {
          return { read: () => effect.end };
        }
        if (pressed) {
          return { read: () => () => {
            // Keep the pressed tile in place while the board's glide runs underneath.
            if (current !== held || glided(current)) effect.end();
          } };
        }
        // A pile's card stands for the others too: it stays painted and the one card joins it.
        // Decided each frame: the tile can become a pile (or stop being one) mid-flight.
        const joinsPile = standsForOthers(current, crossed);
        const checkPicture = !repictured && !joinsPile && pictured(current);
        return {
          prepare: () => {
            if (current !== held) {
              release();
              held = current;
              const holders = stillHolders.get(current) ?? 0;
              stillHolders.set(current, holders + 1);
              if (holders === 0) current.setAttribute(STILL_ATTRIBUTE, "");
            }
            if (checkPicture) unveil(current);
          },
          read: () => {
            const to = tilePose(current);
            if (!to) return effect.end;
            let landing: ReturnType<typeof readPicture> | undefined;
            // A newly mounted tile may fade in. A seat that is off turn stays dimmer.
            if (checkPicture) {
              const paint = paintedOpacity(current);
              still = paint === seen ? still + 1 : 0;
              seen = paint;
              if (paint >= Number(picture.element.style.opacity) || (paint > 0 && still >= 2)) {
                landing = readPicture(current, paint);
              }
            }
            const t = Math.min(1, Math.max(0, (now - began) / duration));
            const at = crossFrame(from.pose, to, t);
            const ready = (repictured || landing || joinsPile || !from.pictured) && glided(current);
            return () => {
              if (landing) {
                if (picture.key === landing.key) {
                  picture.element.style.opacity = String(landing.opacity);
                } else {
                  const next = pictureOf(landing);
                  picture.element.replaceWith(next.element);
                  picture = next;
                }
                repictured = true;
              }
              if (joinsPile) unveil(current);
              else if (current.getAttribute(CROSSING_ATTRIBUTE) !== veil) current.setAttribute(CROSSING_ATTRIBUTE, veil);
              // The tile takes over once its picture and the board's glide are ready.
              if (t === 1 && (ready || now >= began + duration + CROSS_PICTURE_WAIT_MS)) {
                effect.end();
                glow(change, current, pace);
                return;
              }
              card.style.width = `${picture.width}px`;
              card.style.height = `${picture.height}px`;
              card.style.transform = `translate(${at.x - picture.width / 2}px, ${at.y - picture.height / 2}px) `
                + `rotate(${at.angleDeg}deg) scale(${at.width / picture.width})`;
              if (!layer.isConnected) document.body.append(layer);
            };
          },
        };
      };
      drawing.add(draw);
      return draw;
    };

    start.current = () => {
      const changes = departures;
      departures = [];
      const pace = crossPace();
      if (pace === null) return;
      const moving = new Set(changes.map(({ id }) => id));
      const destinations = new Map(changes.map(({ id }) => [id, permanentSurface(id)] as const));
      const taken = new Set<HTMLElement>();
      const began = performance.now();
      const takeoff: DrawFlight[] = [];
      const highlights: Array<() => void> = [];
      for (const { from, ...change } of changes) {
        const tile = destinations.get(change.id);
        const to = tile && tilePose(tile);
        // Members of one pile that move together move as its one card.
        if (!tile || !to || taken.has(tile)) continue;
        // An attachment rides inside its moving host.
        const host = tile.parentElement?.closest<HTMLElement>("[data-permanent-card]");
        if (host && moving.has(Number(host.dataset.permanentCard))) continue;
        taken.add(tile);
        if (!from || takeoff.length >= MAX_FLIGHTS || Math.hypot(to.x - from.pose.x, to.y - from.pose.y) < to.w / 4) {
          highlights.push(() => glow(change, tile, pace));
        } else {
          const wholePile = from.members.every((id) => destinations.get(id) === tile);
          takeoff.push(cross(change, wholePile ? from : { ...from, picture: copyPileMember(from.picture) }, pace, moving, began));
        }
      }
      drawBatch(takeoff, began);
      highlights.forEach((highlight) => highlight());
      queueFrame();
    };

    const unsubscribeGame = useGameStore.subscribe((next, previous) => {
      if (next.gameSessionGeneration !== previous.gameSessionGeneration
        || next.rewindCount !== previous.rewindCount
        || (next.pendingUndoId !== previous.pendingUndoId && next.pendingUndoId !== null)) {
        endAll();
        return;
      }
      const before = previous.gameState;
      const after = next.gameState;
      if (after !== before) {
        for (const effect of [...running.values()]) {
          const object = after?.objects[effect.id];
          // Gone, returned as a new object, or on another side again.
          if (object?.zone !== "Battlefield" || (object.incarnation ?? 0) !== effect.incarnation
            || object.controller !== effect.controller) effect.end();
        }
      }
      if (next.events === previous.events || !next.eventsPresented || next.pendingUndoId !== null
        || !before || !after || crossPace() === null) return;
      const movedZone = new Set(next.events.flatMap((event) => (event.type === "ZoneChanged" ? [event.data.object_id] : [])));
      const changed = new Set(next.events.flatMap((event) => (event.type === "ControllerChanged" ? [event.data.object_id] : [])));
      const sources = new Map<HTMLElement, NonNullable<Departure["from"]>>();
      departures = [...changed].flatMap((id) => {
        const old = before.objects[id];
        const object = after.objects[id];
        if (movedZone.has(id) || old?.zone !== "Battlefield" || object?.zone !== "Battlefield"
          || (old.incarnation ?? 0) !== (object.incarnation ?? 0) || old.controller === object.controller) return [];
        // The board has not repainted yet: the tile is still on its old side.
        const tile = permanentSurface(id);
        if (tile && !sources.has(tile) && sources.size < MAX_FLIGHTS) {
          const pose = tilePose(tile);
          if (pose) {
            sources.set(tile, {
              pose,
              picture: pictureOf(readPicture(tile)),
              pictured: pictured(tile),
              members: (tile.dataset.groupedIds ?? "").trim().split(/\s+/).filter(Boolean).map(Number),
            });
          }
        }
        return [{ id, incarnation: object.incarnation ?? 0, controller: object.controller, from: (tile && sources.get(tile)) ?? null }];
      });
    });

    const stopIfStill = () => {
      if (crossPace() === null) endAll();
    };
    const unsubscribePreferences = usePreferencesStore.subscribe(stopIfStill);
    const unsubscribeMotion = subscribeDrawMotion(stopIfStill);
    document.addEventListener("visibilitychange", stopIfStill);

    return () => {
      unsubscribeGame();
      unsubscribePreferences();
      unsubscribeMotion();
      document.removeEventListener("visibilitychange", stopIfStill);
      endAll();
    };
  }, []);

  // In the commit that repainted the tiles, before the browser shows it.
  useLayoutEffect(() => start.current(), [events]);

  return null;
}
