import { describe, expect, it } from "vitest";

import type { GameEvent } from "../../adapter/types";
import { normalizeEvents, normalizeEventsWithCollected } from "../eventNormalizer";

const regenerated: GameEvent = { type: "Regenerated", data: { object_id: 11 } };
const alsoRegenerated: GameEvent = { type: "Regenerated", data: { object_id: 12 } };

function destroyed(objectId: number): GameEvent {
  return { type: "CreatureDestroyed", data: { object_id: objectId, source_id: 99 } };
}

describe("normalizeEvents collected events", () => {
  it("returns regeneration events without adding a step or time", () => {
    const wipe = [destroyed(1)];
    const { steps, collected } = normalizeEventsWithCollected([...wipe, regenerated, alsoRegenerated]);

    expect(collected).toEqual([regenerated, alsoRegenerated]);
    expect(steps).toEqual(normalizeEvents(wipe));
  });

  it("does not split an open beat around a collected event", () => {
    const { steps, collected } = normalizeEventsWithCollected([destroyed(1), regenerated, destroyed(2)]);

    expect(collected).toEqual([regenerated]);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map(({ event }) => event)).toEqual([destroyed(1), destroyed(2)]);
  });

  it("yields no timed steps for a batch of only collected events but still returns them", () => {
    const events = [regenerated, alsoRegenerated];

    expect(normalizeEventsWithCollected(events)).toEqual({ steps: [], collected: events });
    expect(normalizeEvents(events)).toEqual([]);
  });
});
