import type { GameState, ObjectId, PendingCast, PlayerId, WaitingFor } from "../adapter/types.ts";
/** With no held flight, the stack preview alone represents the targeted card. An activation's
 *  source stays where it is, as it does with motion on. */
export function stillPendingCastId(waiting: WaitingFor | null | undefined): ObjectId | null {
  if (waiting?.type !== "TargetSelection") return null;
  const { object_id, activation_ability_index } = waiting.data.pending_cast;
  return activation_ability_index == null ? object_id : null;
}

/** Defensive projection of the engine's prompt-owned or payment-owned cast.
 * These wire payloads also represent activations; never lift their source. */
function pendingFromPrompt(waiting: WaitingFor | null | undefined): Pick<PendingCast, "object_id" | "activation_ability_index"> | null {
  switch (waiting?.type) {
    case "ActivationCostOneOfChoice":
    case "ChooseAnnouncingOpponent":
    case "ChooseGiftRecipient":
    case "ChooseXValue":
    case "TargetSelection":
    case "ModeChoice":
    case "OptionalCostChoice":
    case "CostTypeChoice":
    case "SpliceOffer":
    case "DefilerPayment":
    case "OrderCostReductions":
    case "BlightChoice":
    case "HarmonizeTapChoice":
      return pendingFields(waiting.data.pending_cast);
    case "CollectEvidenceChoice": {
      const resume = waiting.data.resume;
      return resume.type === "Casting" && resume.data && typeof resume.data === "object" && "pending_cast" in resume.data
        ? pendingFields(resume.data.pending_cast) : null;
    }
    case "PayCost": {
      const resume = waiting.data.resume;
      return resume.type === "Spell" || resume.type === "SpellCost" ? resume.Spell : null;
    }
    default: return null;
  }
}

function pendingFields(value: unknown): Pick<PendingCast, "object_id" | "activation_ability_index"> | null {
  if (!value || typeof value !== "object" || !("object_id" in value) || typeof value.object_id !== "number") return null;
  return {
    object_id: value.object_id,
    activation_ability_index: "activation_ability_index" in value && typeof value.activation_ability_index === "number"
      ? value.activation_ability_index : undefined,
  };
}

export function pendingCastObjectId(state: {
  objects: GameState["objects"];
  waiting_for?: WaitingFor | null;
  pending_cast?: PendingCast | null;
} | null | undefined): number | null {
  if (!state) return null;
  const pending = pendingFromPrompt(state.waiting_for) ?? state.pending_cast;
  if (!pending || pending.activation_ability_index != null) return null;
  const object = state.objects[pending.object_id];
  return object && object.zone !== "Battlefield" && !object.is_token ? object.id : null;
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
