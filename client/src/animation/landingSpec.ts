import type { ObjectId } from "../adapter/types.ts";
import { permanentSurface } from "../components/animation/cardVfx/cardAnchors.ts";
import { useGameStore } from "../stores/gameStore.ts";
import type { GrowTile } from "../components/animation/cardVfx/growTile.ts";

export const BOARD_LAND_PRESS_MS = 110;
export const BOARD_LAND_PRESS_PEAK_MS = 30;
export const BOARD_LAND_PRESS_SCALE_X = 1.012;
export const BOARD_LAND_PRESS_SCALE_Y = 0.98;
export const ORDINARY_LANDING_SPECKS = 110;

/** Main's board travel and press, shared by both renderers. */
const ORDINARY_LANDING = {
  progress: (t: number) => t * t * (3 - 2 * t),
  pressPeak: 0.5,
  pressX: BOARD_LAND_PRESS_SCALE_X,
  pressY: BOARD_LAND_PRESS_SCALE_Y,
};

/** How a permanent comes down onto the battlefield. */
export interface LandingSpec {
  /** The travel curve is `t ** power`, so the card is at its fastest on touchdown. */
  power: number;
  /** The press at its deepest, as scale factors. */
  pressX: number;
  pressY: number;
  /** How many dust specks the New card effects kick out. */
  specks: number;
  /** False where the card lands in a small row: the press alone marks it. */
  dust: boolean;
}

const LANDING_TRAVEL_POWER = 1.6;

/** Heavier cards press deeper and raise more dust, by the engine's mana value. */
function weight(manaValue: number) {
  if (manaValue >= 6) return { pressX: 1.04, pressY: 0.93, specks: 150 };
  if (manaValue >= 4) return { pressX: 1.03, pressY: 0.95, specks: 110 };
  return { pressX: 1.025, pressY: 0.96, specks: 70 };
}

/** A small row is a split-board opponent pane. The board keeps the viewer's own
 *  area outside those panes, whatever seat the viewer holds. */
function inSmallRow(objectId: ObjectId): boolean {
  const controller = useGameStore.getState().gameState?.objects[objectId]?.controller;
  const surface = permanentSurface(objectId)
    // A card with no surface of its own yet lands in its controller's area.
    ?? document.querySelector(`[data-play-surface="${controller}"]`);
  return surface?.closest("[data-split-seats]") != null;
}

/** Read once as the landing starts, after the engine has committed the card. */
export function landingSpecFor(objectId: ObjectId): LandingSpec {
  // The engine publishes no entry for mana value 0 or a face-down card.
  const manaValue = useGameStore.getState().gameState?.derived?.mana_values?.[objectId] ?? 0;
  return { power: LANDING_TRAVEL_POWER, ...weight(manaValue), dust: !inSmallRow(objectId) };
}

/** Commit to the grow landing only when the picture actually starts travelling. */
export function landingAtTakeoff(objectId: ObjectId, tile: GrowTile | null): LandingSpec | null {
  return tile?.startTravel() ? landingSpecFor(objectId) : null;
}

export function landingMotion(landing: LandingSpec | null, t: number, pressTime: number) {
  const { pressX, pressY } = landing ?? ORDINARY_LANDING;
  const peak = landing ? BOARD_LAND_PRESS_PEAK_MS / BOARD_LAND_PRESS_MS : ORDINARY_LANDING.pressPeak;
  const press = Math.max(0, Math.min(pressTime / peak, (1 - pressTime) / (1 - peak)));
  return {
    progress: landing ? t ** landing.power : ORDINARY_LANDING.progress(t),
    scaleX: press * (pressX - 1),
    scaleY: press * (pressY - 1),
  };
}
