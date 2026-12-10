import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import type { CardVfxSpec } from "../../../components/animation/cardVfx/cardVfxSpecs.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../presenters/types.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import { presentEffect } from "../index.ts";

// A resolving spell's damage is the card VFX layer's strike: the layer times
// the hit and calls back, without running the Classic choreography.
vi.mock("../../../components/animation/cardVfx/cardVfxSpecs.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../components/animation/cardVfx/cardVfxSpecs.ts")>()),
  cardVfxSpecFor: () => ({ kind: "strike" }) as unknown as CardVfxSpec,
}));

// The engine's order: the loss, then the damage that causes it.
const burn: GameEvent[] = [
  { type: "LifeChanged", data: { player_id: 1, amount: -3, new_total: { total: 17 }, damage_source: 11 } },
  { type: "DamageDealt", data: { source_id: 11, target: { Player: 1 }, amount: 3, is_combat: false } },
];

/** Whether the strike's impact asked for a floating number. */
function strikeShowsNumber(): boolean {
  const landDamageHit = vi.fn();
  const steps = normalizeEvents(burn);
  expect(steps).toHaveLength(1);
  const strike = steps[0].effects.find(({ event }) => event.type === "DamageDealt")!;
  const context = {
    stepEffects: steps[0].effects,
    owningStepMs: 500,
    snapshotSeq: 1,
    pace: 1,
    vfxQuality: "full",
    reduceMotion: false,
    classic: {
      damageTargetPosition: () => ({ x: 0, y: 0 }),
      landDamageHit,
    } as unknown as ClassicPresenter,
    cardVfx: {
      available: true,
      present: (_spec: CardVfxSpec, _classic: () => void, onImpact?: () => void) => onImpact?.(),
    },
  } as unknown as ChoreographyContext;
  presentEffect(strike, context);
  expect(landDamageHit).toHaveBeenCalledTimes(1);
  return landDamageHit.mock.calls[0][3];
}

describe("a card VFX strike on a player paints its amount once", () => {
  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("leaves the number to a HUD readout that pops it", () => {
    document.body.innerHTML = '<div data-player-hud="1"><div data-life-pop-host="1"></div></div>';
    expect(strikeShowsNumber()).toBe(false);
  });

  it("draws the number where the seat has no such readout", () => {
    document.body.innerHTML = '<button data-player-hud="1"></button>';
    expect(strikeShowsNumber()).toBe(true);
  });
});
