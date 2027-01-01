import type { AttackerInfo, CombatState, ObjectId } from "../adapter/types";

/**
 * CR 509.1h: an attacking creature that was blocked stays blocked after every
 * blocker has left, until it leaves combat, an effect says it becomes
 * unblocked, or the combat phase ends. The engine records that on the
 * attacker itself (`AttackerInfo.blocked` in `crates/engine/src/game/combat.rs`),
 * so the live `blocker_assignments` list is NOT the authority: it loses the
 * entry once the attacker's blockers are gone.
 */
export function blockedAttackers(
  attackers: readonly AttackerInfo[] | null | undefined,
): Set<ObjectId> {
  const ids = new Set<ObjectId>();
  for (const attacker of attackers ?? []) {
    if (attacker.blocked === true) ids.add(attacker.object_id);
  }
  return ids;
}

/**
 * CR 509.1g + CR 510.1d: a creature is a blocking creature exactly while it has
 * a key in `blocker_to_attacker`, and that list may be EMPTY once every attacker
 * it blocked has left combat (it still blocks, it just assigns no combat damage).
 * Reading the attacker-keyed `blocker_assignments` values instead drops the
 * creature as soon as its attacker leaves.
 */
export function blockingCreatures(combat: CombatState | null | undefined): Set<ObjectId> {
  const ids = new Set<ObjectId>();
  for (const key of Object.keys(combat?.blocker_to_attacker ?? {})) {
    ids.add(Number(key));
  }
  return ids;
}
