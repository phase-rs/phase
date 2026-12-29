import type { GameState, ObjectId, PlayerId, WaitingFor } from "../adapter/types.ts";
/** With no held flight, the stack preview alone represents the targeted card. An activation's
 *  source stays where it is, as it does with motion on. */
export function stillPendingCastId(waiting: WaitingFor | null | undefined): ObjectId | null {
  if (waiting?.type !== "TargetSelection") return null;
  const { object_id, activation_ability_index } = waiting.data.pending_cast;
  return activation_ability_index == null ? object_id : null;
}

/** The pending spell, as the engine marks it on its spell stack entry. An
 *  ability entry (activation or trigger) is never a pending spell even when
 *  the engine marks the activation pending. */
export function pendingCastObjectId(state: {
  stack: GameState["stack"];
  derived?: GameState["derived"];
} | null | undefined): number | null {
  if (!state) return null;
  const details = state.derived?.stack_entry_details;
  if (!details) return null;
  const entry = state.stack.find((candidate) =>
    candidate.kind.type === "Spell" && details[String(candidate.id)]?.is_pending === true);
  return entry?.id ?? null;
}

/** The cast locks the caster's hand, even if the card belongs to another seat.
 *  The caster is engine data: the entry's derived controller, else the stack
 *  entry's own. A prompt with no stack entry locks no seat. */
export function pendingCastForSeat(state: GameState | null | undefined, playerId: PlayerId): ObjectId | null {
  const id = pendingCastObjectId(state);
  if (!state || id === null) return null;
  const caster = state.derived?.stack_entry_details?.[String(id)]?.controller
    ?? state.stack.find((entry) => entry.id === id)?.controller;
  return caster === playerId ? id : null;
}
