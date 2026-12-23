import { useMemo } from "react";

import type { CompanionInfo, GameObject, GameState, LegalActionsResult, ObjectId, PlayerId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { zoneSurfaceActionsForObject } from "../viewmodel/cardActionChoice.ts";
import { resolvePileSeat } from "../viewmodel/gameStateView.ts";
import { useStillPendingCast } from "./useStillPendingCast.ts";

type ZoneWing = "exile" | "graveyard";
type ObjectActions = LegalActionsResult["legalActionsByObject"];

/** Everything the player's hand area shows, in fan order (left to right). The fan, the
 *  full-hand drawer, the hand badge and the draw-landing prediction all read it. */
export interface HandArea {
  /** Castable cards in exile. */
  exile: GameObject[];
  /** Hand order, without the card being targeted when no held copy shows it. */
  hand: ObjectId[];
  /** Castable cards in the graveyard. */
  graveyard: GameObject[];
  /** The unused companion: none or one. */
  companion: CompanionInfo[];
}
export type HandAreaSection = keyof HandArea;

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
 * keeps exactly the actions this selector drops.
 */
function selectCastableZoneObjects(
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

export function selectHandArea(
  state: GameState | null | undefined,
  actions: ObjectActions,
  playerId: PlayerId,
  stillPendingId: ObjectId | null,
): HandArea {
  const player = state?.players[playerId];
  return {
    exile: selectCastableZoneObjects(state, actions, "exile", playerId),
    hand: (player?.hand ?? []).filter((id) => state?.objects[id] && id !== stillPendingId),
    graveyard: selectCastableZoneObjects(state, actions, "graveyard", playerId),
    // CR 702.139a + CR 116.2g: a companion is put into the hand from outside the game once.
    // After that the engine shows the real card in hand.
    companion: player?.companion && !player.companion.used ? [player.companion] : [],
  };
}

export function useHandArea(playerId: PlayerId): HandArea {
  const gameState = useGameStore((s) => s.gameState);
  const actions = useGameStore((s) => s.legalActionsByObject);
  const stillPendingId = useStillPendingCast();
  return useMemo(
    () => selectHandArea(gameState, actions, playerId, stillPendingId),
    [gameState, actions, playerId, stillPendingId],
  );
}

/** CR 116.2g: whether the engine offers the companion's special action now. */
export function useCanActivateCompanion(): boolean {
  return useGameStore((s) => s.legalActions.some((action) => action.type === "CompanionToHand"));
}
