import { describe, expect, it } from "vitest";

import type { GameEvent } from "../../adapter/types";
import { normalizeEvents } from "../eventNormalizer";

const regenerated: GameEvent = { type: "Regenerated", data: { object_id: 11 } };
const alsoRegenerated: GameEvent = { type: "Regenerated", data: { object_id: 12 } };

function destroyed(objectId: number): GameEvent {
  return { type: "CreatureDestroyed", data: { object_id: objectId, source_id: 99 } };
}

describe("normalizeEvents regeneration events", () => {
  it("adds no step or time for them", () => {
    const wipe = [destroyed(1)];

    expect(normalizeEvents([...wipe, regenerated, alsoRegenerated])).toEqual(normalizeEvents(wipe));
  });

  it("does not split an open beat around one", () => {
    const steps = normalizeEvents([destroyed(1), regenerated, destroyed(2)]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map(({ event }) => event)).toEqual([destroyed(1), destroyed(2)]);
  });

  it("yields no timed steps for a batch of only regeneration events", () => {
    expect(normalizeEvents([regenerated, alsoRegenerated])).toEqual([]);
  });
});
