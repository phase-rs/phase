import type { BlockerAssignmentPair, GameState, ObjectId, PlayerId } from "../adapter/types.ts";
import type { ArrowEndpoints } from "../components/targeting/arrowVisuals.ts";
import type { AnchorSelectors } from "../hooks/useLiveElementRects.ts";
import { objectAnchorSelectors, playerAnchorSelectors } from "../utils/objectAnchorSelector.ts";
import { blockedAttackers } from "../viewmodel/combatView.ts";
import { isOneOnOne } from "../viewmodel/gameStateView.ts";

export type ArrowTone = "attack" | "block";

/** One arrow that exists: who points at whom. Where it is drawn is the stage's business. */
export interface ArrowRelation extends ArrowEndpoints {
  /** Names the relation, not the surface showing it: the same card or its seat's plate. */
  readonly key: string;
  readonly tone: ArrowTone;
  readonly source: ObjectId;
  /** What stands for each end, most specific first: the card, its pile, its controller's plate. */
  readonly from: AnchorSelectors;
  readonly to: AnchorSelectors;
  /** The seat under attack: the tip stops at its plate, level with its life total. */
  readonly seat?: PlayerId;
  readonly blocked: boolean;
  /** The seat the board is drawn for attacks, is attacked or blocks here. */
  readonly concerning: boolean;
}

function permanentAnchors(id: ObjectId, controller: PlayerId | undefined): AnchorSelectors {
  return [...objectAnchorSelectors(id), ...(controller === undefined ? [] : playerAnchorSelectors(controller))];
}

const known = (ids: (PlayerId | undefined)[]) => ids.filter((id): id is PlayerId => id !== undefined);

/** Every declared attack that still has a target. In a two-player game an attack on
 *  the other player goes without saying. */
export function attackRelations(state: GameState | null, viewer: PlayerId): ArrowRelation[] {
  const combat = state?.combat;
  if (!state || !combat) return [];
  const blocked = blockedAttackers(combat.attackers);
  return combat.attackers.flatMap(({ object_id: source, defending_player: defender }): ArrowRelation[] => {
    // CR 506.4c: the engine leaves out an attacker whose planeswalker or battle left
    // combat. It still attacks, but nothing in particular.
    const target = state.derived?.attack_targets?.[String(source)];
    if (!target) return [];
    const attacking = state.objects[source]?.controller;
    const shared = {
      tone: "attack" as const,
      source,
      from: permanentAnchors(source, attacking),
      // CR 509.1h: a blocked attacker stays blocked after its blockers have left.
      blocked: blocked.has(source),
      concerning: defender === viewer || attacking === viewer,
    };
    switch (target.type) {
      case "Player":
        return isOneOnOne(state) ? [] : [{
          ...shared,
          key: `${source}->p${target.data}`,
          to: playerAnchorSelectors(target.data),
          seat: target.data,
          objectIds: [source],
          playerIds: known([target.data, attacking]),
        }];
      case "Planeswalker":
      case "Battle": {
        const controller = state.objects[target.data]?.controller;
        return [{
          ...shared,
          key: `${source}->o${target.data}`,
          to: permanentAnchors(target.data, controller),
          objectIds: [source, target.data],
          playerIds: known([attacking, controller]),
        }];
      }
      default: {
        const unknownTarget: never = target;
        return unknownTarget;
      }
    }
  });
}

/** Every block: those the engine has accepted (CR 509.1g) and those this player is still choosing. */
export function blockRelations(
  state: GameState | null,
  draft: readonly BlockerAssignmentPair[],
  viewer: PlayerId,
): ArrowRelation[] {
  const pairs = new Map<string, BlockerAssignmentPair>();
  const add = (pair: BlockerAssignmentPair) => pairs.set(pair.join(":"), pair);
  state?.derived?.blocker_assignment_pairs?.forEach(add);
  for (const [attacker, blockers] of Object.entries(state?.combat?.blocker_assignments ?? {})) {
    for (const blocker of blockers) add([blocker, Number(attacker)]);
  }
  draft.forEach(add);
  return Array.from(pairs, ([key, [blocker, attacker]]) => {
    const blocking = state?.objects[blocker]?.controller;
    const attacking = state?.objects[attacker]?.controller;
    return {
      key,
      tone: "block",
      source: blocker,
      from: permanentAnchors(blocker, blocking),
      to: permanentAnchors(attacker, attacking),
      blocked: false,
      concerning: blocking === viewer || attacking === viewer,
      objectIds: [blocker, attacker],
      playerIds: known([blocking, attacking]),
    };
  });
}
