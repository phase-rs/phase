import i18n from "i18next";
import { describe, expect, it } from "vitest";

import type { SerializedAbilityCost } from "../../../adapter/types.ts";
import { describeAdditionalCost } from "../describeAdditionalCost.ts";

const returnToHand = (
  count: number,
  type_filters: unknown[],
  controller: string | null,
  properties: unknown[],
): SerializedAbilityCost => ({
  type: "ReturnToHand",
  count,
  filter: { type: "Typed", type_filters, controller, properties },
});

describe("describeAdditionalCost for a return to hand", () => {
  const t = i18n.getFixedT("en", "game");

  it.each([
    ["with no other property", []],
    ["beside a can't-be-beamed-up bar", [{ type: "CanBeBeamedUp" }]],
  ])("names one creature you control %s", (_, properties) => {
    expect(describeAdditionalCost(returnToHand(1, ["Creature"], "You", properties), t)).toBe(
      "+ Return a creature you control to its owner's hand",
    );
  });

  it.each([
    ["Daze's Island", returnToHand(1, [{ Subtype: "Island" }], "You", [])],
    ["two creatures", returnToHand(2, ["Creature"], "You", [])],
    ["any creature", returnToHand(1, ["Creature"], null, [])],
    ["an artifact creature", returnToHand(1, ["Artifact", "Creature"], "You", [])],
    ["a tapped creature", returnToHand(1, ["Creature"], "You", [{ type: "Tapped" }])],
    ["no filter", { type: "ReturnToHand", count: 1 }],
  ] satisfies [string, SerializedAbilityCost][])("keeps the permanent text for %s", (_, cost) => {
    expect(describeAdditionalCost(cost, t)).toBe("+ Return a permanent to its owner's hand");
  });
});
