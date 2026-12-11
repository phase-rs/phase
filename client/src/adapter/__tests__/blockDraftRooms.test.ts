import { describe, expect, it, vi } from "vitest";

import { runEngineQuery, type EngineModule } from "../engine-queries";

// The engine owns the arithmetic (`combat.rs::block_draft_rooms`). This pins the
// query table's own job: ask once per blocker that HAS a published capacity row,
// pass an explicit unlimited grant (`null`) through, and never ask for a blocker
// the prompt published nothing for.
function fakeEngine() {
  const blockDraftRooms = vi.fn((capacity: number | null, candidates: number) =>
    Uint32Array.of(candidates, capacity ?? -1),
  );
  return { engine: { blockDraftRooms } as unknown as EngineModule, blockDraftRooms };
}

describe("blockDraftRooms query", () => {
  it("asks the engine per published row with that blocker's offered count, and keeps a null grant", () => {
    const { engine, blockDraftRooms } = fakeEngine();

    // 100 Grizzly Bears (one), 101 Palace Guard (any number), 102 Foriysian Brigade (two).
    const rows = runEngineQuery(engine, "blockDraftRooms", [
      { "100": 1, "101": null, "102": 2 },
      { "100": 3, "101": 3, "102": 2 },
    ]);

    expect(Object.keys(rows).sort()).toEqual(["100", "101", "102"]);
    expect(blockDraftRooms.mock.calls).toEqual([
      [1, 3],
      [null, 3],
      [2, 2],
    ]);
  });

  it("gives a blocker with no published capacity no row, never an unlimited one", () => {
    const { engine, blockDraftRooms } = fakeEngine();

    const rows = runEngineQuery(engine, "blockDraftRooms", [{ "100": 1 }, { "100": 3, "103": 3 }]);

    expect(Object.keys(rows)).toEqual(["100"]);
    expect(blockDraftRooms).toHaveBeenCalledTimes(1);
    expect(blockDraftRooms).toHaveBeenCalledWith(1, 3);
  });
});
