import { useMemo } from "react";

import type { GameObject, GameState, LegalActionsResult, PlayerId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { zoneSurfaceActionsForObject } from "../viewmodel/cardActionChoice.ts";
import { resolvePileSeat } from "../viewmodel/gameStateView.ts";

type ZoneWing = "exile" | "graveyard";
type ObjectActions = LegalActionsResult["legalActionsByObject"];

export function selectCastableZoneObjects(
  state: GameState | null | undefined,
  actions: ObjectActions,
  zone: ZoneWing,
  playerId: PlayerId,
): GameObject[] {
  if (!state) return [];
  const ids = zone === "graveyard"
    ? state.players[resolvePileSeat(state, "graveyard", playerId)]?.graveyard
    : state.exile;
  const result: GameObject[] = [];
  for (const id of ids ?? []) {
    const object = state.objects[id];
    if (!object || (zone === "exile" && object.owner !== playerId)) continue;
    if (zoneSurfaceActionsForObject(actions, object, id).length > 0) result.push(object);
  }
  return result;
}

/**
 * Castable / activatable objects in a player's graveyard or exile — engine
 * authority. Only objects the engine surfaces a legal action for (CastSpell /
 * PlayLand / an activated ability) are returned, so foretell / flashback /
 * escape / adventure-from-exile etc. appear exactly when their timing and
 * permission predicates pass.
 *
 * CR 702.143a: foretold cards in exile are face-down but their owner may cast
 * them later — the engine only emits `CastSpell` once timing allows, so
 * `legalActionsByObject` is the single source of truth here. There is
 * deliberately NO client-side `!face_down` filter (that was an override that
 * hid foretold cards from their owner — issue #320).
 *
 * CR 702.66 (Delve) / CR 702.51 (Convoke): a mana-payment tap (`TapForConvoke`,
 * classified by `isManaObjectAction`) is NOT a cast/play affordance — it exiles
 * the graveyard card to pay a cost. Those are excluded here so a Delve payment
 * doesn't dump the entire graveyard into the hand fan; the player exiles them
 * from the graveyard delve modal (`ZoneViewer`, `canDelveFromGraveyard`), which
 * keeps exactly the actions this hook drops.
 *
 * Consumed by `PlayerHand` to render the in-fan castable graveyard/exile wings.
 */
export function useCastableZoneObjects(zone: ZoneWing, playerId: PlayerId): GameObject[] {
  const gameState = useGameStore((s) => s.gameState);
  const actions = useGameStore((s) => s.legalActionsByObject);
  return useMemo(() => selectCastableZoneObjects(gameState, actions, zone, playerId), [gameState, actions, zone, playerId]);
}
