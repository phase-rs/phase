import type { ObjectId } from "../adapter/types.ts";
import { permanentSurface } from "../components/animation/cardVfx/cardAnchors.ts";
import { useGameStore } from "../stores/gameStore.ts";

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
