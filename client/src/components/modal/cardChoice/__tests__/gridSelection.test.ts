import { afterEach, describe, it, expect } from "vitest";
import { act, cleanup, renderHook } from "@testing-library/react";
import type { GameObject, ManaCost, ObjectId } from "../../../../adapter/types.ts";
import { buildGameObjectWithCoreTypes } from "../../../../test/factories/gameObjectFactory.ts";
import {
  orderCards,
  groupCards,
  filterCards,
  applyBulk,
  rangeAdd,
  organizeCards,
} from "../gridSelection.ts";
import { useCardOrganizer } from "../useCardOrganizer.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { buildGameState } from "../../../../test/factories/gameStateFactory.ts";

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null });
});

const cost = (generic: number): ManaCost => ({ type: "Cost", shards: [], generic } as ManaCost);

function obj(
  id: number,
  name: string,
  types: string[],
  generic: number,
  color: GameObject["color"],
): GameObject {
  return buildGameObjectWithCoreTypes(types, {
    id,
    card_id: id,
    name,
    mana_cost: cost(generic),
    color,
    base_color: color,
  });
}

const objects: Record<ObjectId, GameObject> = {
  1: obj(1, "Zealot", ["Creature"], 3, ["Red"]),
  2: obj(2, "Island", ["Land"], 0, []),
  3: obj(3, "Ancestral", ["Instant"], 1, ["Blue"]),
  4: obj(4, "Bear", ["Creature"], 2, ["Green"]),
};
const all: ObjectId[] = [1, 2, 3, 4];
// As the engine publishes them: Island (mana value 0) has no entry.
const manaValues = { 1: 3, 3: 1, 4: 2 };

describe("orderCards", () => {
  it("sorts by name A->Z", () => {
    expect(orderCards(all, objects, "name", manaValues)).toEqual([3, 4, 2, 1]);
  });
  it("sorts by ascending cmc, stable on ties", () => {
    expect(orderCards(all, objects, "cmc", manaValues)).toEqual([2, 3, 4, 1]);
  });
  it("returns input order for 'none'", () => {
    expect(orderCards(all, objects, "none", manaValues)).toEqual([1, 2, 3, 4]);
  });
});

describe("groupCards", () => {
  it("groups by primary core type with per-group ids", () => {
    const groups = groupCards([1, 4, 2, 3], objects, "type");
    expect(groups).toEqual([
      { key: "Creature", ids: [1, 4] },
      { key: "Land", ids: [2] },
      { key: "Instant", ids: [3] },
    ]);
  });
  it("returns a single unnamed group for 'none'", () => {
    expect(groupCards(all, objects, "none")).toEqual([{ key: "", ids: [1, 2, 3, 4] }]);
  });
});

describe("filterCards", () => {
  const playable = new Set<ObjectId>([1, 3]);

  it("returns input order unchanged for 'none'", () => {
    expect(filterCards(all, objects, "none", playable)).toEqual([1, 2, 3, 4]);
  });

  it("keeps only engine-playable ids for 'playable' (never re-derives legality)", () => {
    expect(filterCards(all, objects, "playable", playable)).toEqual([1, 3]);
  });

  it("keeps creatures, matching across the whole core_types array", () => {
    // An Artifact Creature and a Land Creature both count as creatures.
    const objs = {
      ...objects,
      5: obj(5, "Myr", ["Artifact", "Creature"], 1, []),
      6: obj(6, "Dryad Arbor", ["Land", "Creature"], 0, ["Green"]),
    };
    expect(filterCards([1, 2, 3, 4, 5, 6], objs, "creatures", playable)).toEqual([1, 4, 5, 6]);
  });

  it("keeps lands, including a Land Creature", () => {
    const objs = { ...objects, 6: obj(6, "Dryad Arbor", ["Land", "Creature"], 0, ["Green"]) };
    expect(filterCards([1, 2, 3, 6], objs, "lands", new Set())).toEqual([2, 6]);
  });

  it("keeps nonland — a Land Creature is a land, so it is excluded", () => {
    const objs = { ...objects, 6: obj(6, "Dryad Arbor", ["Land", "Creature"], 0, ["Green"]) };
    expect(filterCards([1, 2, 3, 6], objs, "nonland", new Set())).toEqual([1, 3]);
  });

  it("treats a missing object as typeless: excluded from creatures, kept by nonland", () => {
    expect(filterCards([1, 99], objects, "creatures", new Set())).toEqual([1]);
    expect(filterCards([1, 99], objects, "nonland", new Set())).toEqual([1, 99]);
  });

  it("preserves input order and never mutates the source array", () => {
    const input: ObjectId[] = [4, 2, 1, 3];
    const result = filterCards(input, objects, "nonland", playable);
    expect(result).toEqual([4, 1, 3]);
    expect(input).toEqual([4, 2, 1, 3]);
  });
});

describe("applyBulk", () => {
  it("select-all fills to cap in display order", () => {
    expect(applyBulk("all", all, new Set(), 2)).toEqual(new Set([1, 2]));
  });
  it("clear empties", () => {
    expect(applyBulk("clear", all, new Set([1, 2]), 2)).toEqual(new Set());
  });
  it("invert takes the complement, truncated to cap in display order", () => {
    // value = {1}; complement = {2,3,4}; cap 2 -> first two of display order = {2,3}
    expect(applyBulk("invert", all, new Set([1]), 2)).toEqual(new Set([2, 3]));
  });
});

describe("rangeAdd", () => {
  it("adds the inclusive index range, respecting cap", () => {
    expect(rangeAdd(all, 0, 3, new Set(), 3)).toEqual(new Set([1, 2, 3]));
  });
  it("handles reversed indices", () => {
    expect(rangeAdd(all, 3, 1, new Set(), 10)).toEqual(new Set([2, 3, 4]));
  });
  it("clamps out-of-bounds endpoints and never adds undefined", () => {
    // A stale shift anchor past the end (10) plus an unmapped index (-1) must
    // clamp into [0, len-1] rather than indexing past the dense list and
    // polluting the set with `undefined` (which fails engine set-membership).
    const result = rangeAdd(all, 10, -1, new Set(), 10);
    expect(result).toEqual(new Set([1, 2, 3, 4]));
    expect([...result]).not.toContain(undefined);
  });
  it("returns the existing value unchanged for an empty list", () => {
    expect(rangeAdd([], 0, 5, new Set([1]), 10)).toEqual(new Set([1]));
  });
});

describe("shared display ordering", () => {
  it("filters, queries, sorts and groups without changing the source order", () => {
    const cards = [4, 2, 1, 3];
    expect(organizeCards(cards, objects, {
      filter: "playable",
      playableIds: new Set([1, 2, 3]),
      query: " al ",
      sort: "name",
      group: "type",
      manaValues,
    })).toEqual({
      filtered: [2, 1, 3],
      matched: [1, 3],
      ordered: [3, 1],
      groups: [
        { key: "Instant", ids: [3] },
        { key: "Creature", ids: [1] },
      ],
    });
    expect(cards).toEqual([4, 2, 1, 3]);
  });

  it("sorts by the engine's mana values, so a split card counts both halves", () => {
    // Fire // Ice: the object's own cost is Fire's {1}{R}, below Zealot's 3.
    const withSplit = { ...objects, 5: obj(5, "Fire", ["Instant"], 2, ["Red"]) };
    useGameStore.setState({
      gameState: buildGameState({ derived: { mana_values: { ...manaValues, 5: 4 } } }),
    });
    const cards = [5, 1];
    const { result } = renderHook(() => useCardOrganizer({ cards, objects: withSplit }));
    act(() => result.current.setSort("cmc"));
    expect(result.current.ordered).toEqual([1, 5]);
  });

  it("updates the hook's display axes while keeping the source list intact", () => {
    const playableIds = new Set([1, 3, 4]);
    const { result } = renderHook(() => useCardOrganizer({
      cards: all,
      objects,
      playableIds,
    }));
    act(() => {
      result.current.setFilter("playable");
      result.current.setQuery("al");
      result.current.setSort("name");
      result.current.setGroup("type");
    });
    expect(result.current.filtered).toEqual([1, 3, 4]);
    expect(result.current.matched).toEqual([1, 3]);
    expect(result.current.ordered).toEqual([3, 1]);
    expect(result.current.groups).toEqual([
      { key: "Instant", ids: [3] },
      { key: "Creature", ids: [1] },
    ]);
    expect(all).toEqual([1, 2, 3, 4]);
  });
});
