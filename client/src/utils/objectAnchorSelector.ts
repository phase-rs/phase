import type { ObjectId, PlayerId } from "../adapter/types.ts";
import type { AnchorSelectors } from "../hooks/useLiveElementRects.ts";

export function objectAnchorSelector(objectId: ObjectId): string {
  return `[data-object-id="${objectId}"], [data-grouped-ids~="${objectId}"]`;
}

/**
 * The surfaces that stand for an object, most specific first: its own card
 * before a group representative that merely covers it. One comma selector cannot
 * say this, because it matches in document order.
 */
export function objectAnchorSelectors(objectId: ObjectId): AnchorSelectors {
  return [`[data-object-id="${objectId}"]`, `[data-grouped-ids~="${objectId}"]`];
}

/**
 * The surfaces that stand for a seat, most specific first.
 *
 * The rendered seat plate is a `div` (`PlayerHud`, the 1v1 `OpponentHud`, and
 * `OpponentSeatHeader` for a focused opponent); the rail tab that also carries
 * `data-player-hud` is a `button`. Preferring the plate keeps an arrow on the
 * seat's own chrome when both exist, and still finds the tab for a seat whose
 * board is not on screen. The last entry keeps a future element type working.
 * An attack arrow's aim looks for the life total inside the plate element this
 * resolves to (never on another surface such as the rail tab), and falls back
 * to that plate's centre when it has no visible life total.
 */
export function playerAnchorSelectors(playerId: PlayerId): AnchorSelectors {
  return [
    `div[data-player-hud="${playerId}"]`,
    `button[data-player-hud="${playerId}"]`,
    `[data-player-hud="${playerId}"]`,
  ];
}

/** Where a swing or damage effect on a seat lands: the life total on its
 *  plate, then the plate itself, then the same on its rail tab. Attack arrows
 *  stop at the plate edge instead; see `useAttackerArrowPositions`. */
export function playerStruckSelectors(playerId: PlayerId): AnchorSelectors {
  return playerAnchorSelectors(playerId).flatMap((plate) => [`${plate} [data-life-total="${playerId}"]`, plate]);
}
