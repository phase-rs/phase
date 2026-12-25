import { describe, expect, it } from "vitest";

import type { GameEvent } from "../../adapter/types";
import { normalizeEvents, normalizeEventsWithCollected } from "../eventNormalizer";

const regenerated: GameEvent = { type: "Regenerated", data: { object_id: 11 } };
const phasedOut: GameEvent = { type: "PermanentPhasedOut", data: { object_id: 12, indirect: false } };
const indirectlyPhasedOut: GameEvent = { type: "PermanentPhasedOut", data: { object_id: 13, indirect: true } };
const phasedIn: GameEvent = { type: "PermanentPhasedIn", data: { object_id: 12 } };

function destroyed(objectId: number): GameEvent {
  return { type: "CreatureDestroyed", data: { object_id: objectId, source_id: 99 } };
}

describe("normalizeEvents collected events", () => {
  it("returns regeneration and phasing events without adding a step or time", () => {
    const wipe = [destroyed(1)];
    const { steps, collected } = normalizeEventsWithCollected([
      ...wipe,
      regenerated,
      phasedOut,
      phasedIn,
    ]);

    expect(collected).toEqual([regenerated, phasedOut, phasedIn]);
    expect(steps).toEqual(normalizeEvents(wipe));
  });

  it("does not split an open beat around a collected event", () => {
    const { steps, collected } = normalizeEventsWithCollected([
      destroyed(1),
      regenerated,
      indirectlyPhasedOut,
      destroyed(2),
    ]);

    expect(collected).toEqual([regenerated, indirectlyPhasedOut]);
    expect(steps).toHaveLength(1);
    expect(steps[0].effects.map(({ event }) => event)).toEqual([destroyed(1), destroyed(2)]);
  });

  it("yields no timed steps for a batch of only collected events but still returns them", () => {
    const events = [regenerated, phasedOut, phasedIn];

    expect(normalizeEventsWithCollected(events)).toEqual({ steps: [], collected: events });
    expect(normalizeEvents(events)).toEqual([]);
  });
});
