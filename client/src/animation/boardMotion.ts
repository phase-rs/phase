import type { GameState, Zone } from "../adapter/types.ts";
import type { AnimationEvent, AnimationStep, StepEffect } from "./types.ts";
import type { CardPose } from "../components/animation/cardVfx/cardAnchors.ts";
import type { LandingSpec } from "./landingSpec.ts";

export type BoardFlightMode = "cast" | "resolve-permanent" | "resolve-spell" | "stack-transfer" | "activation-copy";

export interface BoardFlightWash {
  startMs: number;
  durationMs: number;
  look: "water" | "pale";
}

/** Absolute frame-clock times, captured before the snapshot commits. */
export interface BoardFlightTiming {
  leaveAtMs: number;
  wash?: BoardFlightWash;
  /** The earliest counter-wash start on this flight's clock; a late launch shifts the whole clock. */
  clockStartMs?: number;
  /** When a board flight actually started travelling, for a renderer taking over mid-flight. */
  startedAtMs?: number;
}

/** Shift a counter clock to its launch so the wash is not already spent.
 *  Every flight of the clock carries the same earliest start and launch. */
export function boardFlightTimingAtLaunch(
  timing: BoardFlightTiming | undefined, launchMs: number,
): BoardFlightTiming | undefined {
  if (timing?.clockStartMs === undefined) return timing;
  const shift = Math.max(0, launchMs - timing.clockStartMs);
  if (shift === 0) return timing;
  return {
    ...timing,
    leaveAtMs: timing.leaveAtMs + shift,
    ...(timing.wash && { wash: { ...timing.wash, startMs: timing.wash.startMs + shift } }),
  };
}

export type BoardFlightLayer = "board" | "drawer" | "review";

export function boardFlightWashAmount(now: number, wash: BoardFlightWash): number {
  const t = Math.min(1, Math.max(0, (now - wash.startMs) / wash.durationMs));
  return t * t * (3 - 2 * t);
}

export const BOARD_CAST_MS = 260;
export const BOARD_STACK_SLIDE_MS = 180;
export const BOARD_LAND_MS = 280;
/** One board-flight budget for arrivals across graveyards, exile and libraries. */
export const PILE_ARRIVAL_BATCH_MAX = 12;
/** An activated permanent's copy travels straight, on the same curve as a cast. */
export const ACTIVATION_COPY_MS = 264;
export const BOARD_LAND_PRESS_MS = 110;
/** When the press is deepest, after touchdown. */
export const BOARD_LAND_PRESS_PEAK_MS = 30;
/** The still highlight an arrival gets where motion is reduced or quality is minimal. */
export const BOARD_ARRIVAL_FLASH_MS = 400;
const BOARD_SPELL_FADE_MS = 260;
export const BOARD_SPELL_FADE_SCALE = 0.7;

export function boardFlightMs(mode: BoardFlightMode): number {
  switch (mode) {
    case "cast": return BOARD_CAST_MS;
    case "resolve-permanent": return BOARD_LAND_MS;
    case "activation-copy": return ACTIVATION_COPY_MS;
    case "resolve-spell":
    case "stack-transfer": return BOARD_SPELL_FADE_MS;
  }
}

export function isPileArrivalOrigin(zone: Zone | null): boolean {
  return zone === "Graveyard" || zone === "Exile" || zone === "Library";
}

export function isPileArrival(event: AnimationEvent, post?: GameState | null): boolean {
  if (event.type !== "ZoneChanged") return false;
  const { from, to, object_id, record } = event.data;
  const entrant = post?.objects[object_id];
  return isPileArrivalOrigin(from) && to === "Battlefield" && entrant?.zone === to
    && record?.entered_incarnation != null && entrant.incarnation === record.entered_incarnation;
}

export function isBoardFlightEvent(event: AnimationEvent, post?: GameState | null): boolean {
  if (event.type === "SpellCast" || event.type === "StackPushed" || event.type === "SpellCastCancelled") return true;
  if (event.type !== "ZoneChanged") return false;
  const { object_id, from, to, record } = event.data;
  if (from === "Stack") return to === "Battlefield" || to === "Graveyard" || to === "Exile" || to === "Hand" || to === "Library" || to === "Command";
  if (from === null || to !== "Battlefield") return false;
  // Hand arrivals use the same set-down even when an effect put the card there.
  if (from === "Hand") return true;
  if (isPileArrivalOrigin(from)) return isPileArrival(event, post);
  // The move record describes departure; the engine stamps a played land on arrival.
  const entrant = post?.objects[object_id];
  return entrant?.zone === to && entrant.played_from_zone === from
    && record?.entered_incarnation != null && entrant.incarnation === record.entered_incarnation;
}

const stackSlideWaits = new WeakMap<AnimationStep, number>();

/** The stack presenter's wait (before the Director's pace) for the slide this
 *  step shows; 0 when it shows none. Undefined when no stack presenter decided. */
export function recordStackSlideWait(step: AnimationStep, waitMs: number): void {
  stackSlideWaits.set(step, waitMs);
}

export function clearStackSlideWait(step: AnimationStep): void {
  stackSlideWaits.delete(step);
}

export function stackSlideWaitMs(step: AnimationStep): number | undefined {
  return stackSlideWaits.get(step);
}

/** Reserve space in the stack's own layout, without mounting the incoming card. */
export function stackSlideCue(effects: readonly StepEffect[]) {
  for (const { event, boardFlightPacing } of effects) {
    if ((boardFlightPacing ?? 1) <= 0 || !isBoardFlightEvent(event)) continue;
    if (event.type === "SpellCast" || event.type === "StackPushed") {
      return { delta: 1, delay: 160, pacing: boardFlightPacing ?? 1 };
    }
    // A cancelled cast's return flight is presentation-only after its commit:
    // it has no stack-slide wait that may hold the next input.
    if (event.type === "ZoneChanged" && event.data.from === "Stack") {
      return { delta: -1, delay: event.data.to === "Battlefield" ? 120 : 220, pacing: boardFlightPacing ?? 1 };
    }
  }
  return null;
}

/** Viewport-space pose and independent set-down scale for both renderers. */
export function boardFlightFrame(
  mode: BoardFlightMode, from: CardPose, to: CardPose, elapsed: number, duration: number, pressMs: number,
  /** `landingSpecFor` the card for a `resolve-permanent` flight, else null. */
  landing: LandingSpec | null,
) {
  const t = Math.min(1, elapsed / duration);
  const straight = mode === "activation-copy";
  // A slow start: after a short delay past the first paint, the card is still near its source.
  const progress = landing ? t ** landing.power : t * t * (3 - 2 * t);
  const swell = straight ? 0 : Math.sin(Math.PI * t);
  const lift = mode === "cast" ? 22 : mode === "resolve-permanent" ? 16 : 0;
  const tilt = mode === "cast" ? 2 : mode === "resolve-permanent" ? -2 : 0;
  const turn = ((to.angleDeg - from.angleDeg + 540) % 360) - 180;
  const fade = mode === "resolve-spell";
  const scale = fade ? 1 - (1 - BOARD_SPELL_FADE_SCALE) * progress : 1 + 0.04 * swell;
  // Down fast to the peak, then a slower rise over the rest of the press.
  const down = pressMs > 0 ? (elapsed - duration) / pressMs : 0;
  const peak = BOARD_LAND_PRESS_PEAK_MS / BOARD_LAND_PRESS_MS;
  const press = Math.max(0, down < peak ? down / peak : (1 - down) / (1 - peak));
  return {
    t,
    x: from.x + (to.x - from.x) * progress,
    y: from.y + (to.y - from.y) * progress - lift * swell,
    w: from.w + (to.w - from.w) * progress,
    h: from.h + (to.h - from.h) * progress,
    angleDeg: from.angleDeg + turn * progress + tilt * swell,
    scaleX: scale + press * ((landing?.pressX ?? 1) - 1),
    scaleY: scale + press * ((landing?.pressY ?? 1) - 1),
    alpha: fade ? 1 - progress : 1,
  };
}
