import type { TFunction } from "i18next";

import type { SerializedAbilityCost } from "../../adapter/types.ts";

/**
 * CR 601.2f-h: Compact display copy for the non-mana portion of an
 * alternative cost (Solitude's Evoke "Exile a white card from your hand",
 * Sabin's Blitz "Discard a card", Tenacious Underdog's Blitz "Pay 2 life",
 * Detective's Phoenix's Bestow "Collect evidence 6"). Mirrors the engine's
 * typed `AbilityCost` taxonomy 1:1 by the discriminant `type` field and shows
 * the amounts the engine provides — the FE does not interpret game state, it
 * just renders the engine-provided variant.
 */
export function describeAdditionalCost(
  cost: SerializedAbilityCost,
  t: TFunction<"game">,
): string {
  switch (cost.type) {
    case "Exile":
      return t("alternativeCost.additionalExile");
    case "Sacrifice":
      return t("alternativeCost.additionalSacrifice");
    case "ReturnToHand":
      return returnsOneCreatureYouControl(cost)
        ? t("alternativeCost.additionalReturnCreatureToHand")
        : t("alternativeCost.additionalReturnToHand");
    case "PayLife": {
      const amount = fixedAmount(cost.amount);
      return amount === null
        ? t("alternativeCost.additionalPayLife")
        : t("alternativeCost.additionalPayLifeAmount", { amount });
    }
    case "Discard":
      return t("alternativeCost.additionalDiscard");
    case "TapCreatures":
      return cost.direction?.type === "Untap"
        ? t("alternativeCost.additionalUntapCreatures")
        : t("alternativeCost.additionalTapCreatures");
    case "CollectEvidence":
      return typeof cost.amount === "number"
        ? t("alternativeCost.additionalCollectEvidence", { amount: cost.amount })
        : t("alternativeCost.additionalGeneric", { type: cost.type });
    default:
      return t("alternativeCost.additionalGeneric", { type: cost.type });
  }
}

/**
 * Whether the engine sent a return of exactly one "creature you control".
 * `CanBeBeamedUp` (CR 702.196b) only bars creatures an effect names, so the
 * printed requirement reads the same with it.
 */
function returnsOneCreatureYouControl(cost: SerializedAbilityCost): boolean {
  const filter = cost.filter as {
    type?: string;
    type_filters?: unknown[];
    controller?: unknown;
    properties?: { type?: string }[];
  } | null | undefined;
  return cost.count === 1
    && cost.from_zone == null
    && filter?.type === "Typed"
    && filter.controller === "You"
    && filter.type_filters?.length === 1
    && filter.type_filters[0] === "Creature"
    && (filter.properties ?? []).every((property) => property.type === "CanBeBeamedUp");
}

/**
 * CR 118.9: Display copy for the non-mana alternative cost a during-resolution
 * cast offer pays instead of the spell's mana cost (Amped Raptor's energy, The
 * Infamous Cruelclaw's discard, Bismuth Mindrender's life), phrased to follow
 * "by". Like `describeAdditionalCost`, it maps the engine's typed cost to copy
 * and computes nothing.
 */
export function describeAlternativeCastCost(
  cost: SerializedAbilityCost,
  t: TFunction<"game">,
): string {
  switch (cost.type) {
    case "PayEnergy": {
      const amount = fixedAmount(cost.amount);
      if (amount !== null) return t("cascadeChoice.altCostEnergyAmount", { amount });
      return isSelfManaValue(cost.amount)
        ? t("cascadeChoice.altCostEnergyManaValue")
        : t("cascadeChoice.altCostGeneric");
    }
    case "PayLife": {
      const amount = fixedAmount(cost.amount);
      if (amount !== null) return t("cascadeChoice.altCostLifeAmount", { amount });
      return isSelfManaValue(cost.amount)
        ? t("cascadeChoice.altCostLifeManaValue")
        : t("cascadeChoice.altCostGeneric");
    }
    case "Discard":
      return fixedAmount(cost.count) === 1
        ? t("cascadeChoice.altCostDiscard")
        : t("cascadeChoice.altCostGeneric");
    default:
      return t("cascadeChoice.altCostGeneric");
  }
}

/** Whether the engine sent a `QuantityExpr` reading the spell's own mana value. */
function isSelfManaValue(amount: unknown): boolean {
  if (typeof amount !== "object" || amount === null) return false;
  const expr = amount as { type?: unknown; qty?: { type?: unknown } };
  return expr.type === "Ref" && expr.qty?.type === "SelfManaValue";
}

/** The engine-provided number of a `QuantityExpr` the engine sent as `Fixed`. */
function fixedAmount(amount: unknown): number | null {
  if (
    typeof amount === "object"
    && amount !== null
    && (amount as { type?: unknown }).type === "Fixed"
    && typeof (amount as { value?: unknown }).value === "number"
  ) {
    return (amount as { value: number }).value;
  }
  return null;
}
