import { describe, expect, it } from "vitest";

import type { DerivedViews, GameObject } from "../../../adapter/types";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { KEYWORD_STRIP_GEOMETRY, permanentKeywordStrip, permanentPaintEnvelope } from "../tapGeometry.ts";

function envelope(object: GameObject, derived: Partial<DerivedViews> = {}, tapAngle = 8) {
  return permanentPaintEnvelope(
    object.id, { [object.id]: object }, derived as DerivedViews, "full_card", true, 1, tapAngle,
  );
}

describe("marker column geometry", () => {
  it("draws no column without keywords or when the preference hides it", () => {
    expect(permanentKeywordStrip("full_card", true, 0)).toBeNull();
    expect(permanentKeywordStrip("full_card", false, 4)).toBeNull();
  });

  it("budgets three cells including the overflow cell, so a long list is the same height as three", () => {
    expect(KEYWORD_STRIP_GEOMETRY.maxCells).toBe(3);
    const three = permanentKeywordStrip("art_crop", true, 3)!;
    const seven = permanentKeywordStrip("art_crop", true, 7)!;
    expect(seven.outset).toBe(three.outset);
    expect(permanentKeywordStrip("art_crop", true, 1)!.outset).not.toBe(three.outset);
  });

  it("never lets the column leave the face: its top plus its height cap is under the whole face", () => {
    const { top, maxHeight } = KEYWORD_STRIP_GEOMETRY;
    expect(top + maxHeight).toBeLessThan(1);
  });

  it("sizes markers from the card width, floored at 11px and capped by the fitted decoration scale", () => {
    const art = permanentKeywordStrip("art_crop", true, 2)!.badgeSize;
    const full = permanentKeywordStrip("full_card", true, 2)!.badgeSize;
    expect(art).toBe("clamp(11px, calc(calc(var(--art-crop-w) * 1) * 0.22), calc(22px * var(--deco-scale, var(--screen-scale))))");
    expect(full).toBe("clamp(11px, calc(calc(var(--card-w) * 1) * 0.2), calc(24px * var(--deco-scale, var(--screen-scale))))");
  });
});

describe("paint envelope for markers", () => {
  const bears = () => gameObjectFactory.creature(2, 2).onBattlefield().named("Grizzly Bears").params({ id: 7 });

  it("reserves nothing extra for a plain permanent", () => {
    const plain = bears().build();
    expect(envelope(plain).blockEnd).not.toContain("--screen-scale");
  });

  it.each([8, 90])("does not reserve space for rendered statuses at %i degrees", (angle) => {
    const plain = bears().build();
    const derived: Partial<DerivedViews> = { battlefield_statuses: {
      [plain.id]: [{ kind: "goaded", players: [0] }, { kind: "cant_be_blocked", source_name: "Rogue's Passage" }],
    } };
    expect(envelope(plain, derived, angle)).toEqual(envelope(plain, {}, angle));
  });
});
