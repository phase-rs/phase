import { describe, expect, it } from "vitest";

import type {
  GameObject,
  Keyword,
  ObjectAttribution,
  TransientContinuousEffect,
} from "../../adapter/types";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory";
import {
  buildGrantedKeywordSources,
  buildPTSources,
  formatPTDelta,
  lookupKeywordSource,
} from "../attribution";

function makeObject(overrides: Partial<GameObject>): GameObject {
  return buildGameObject({
    id: 1,
    card_id: 0,
    name: "Object",
    card_types: { supertypes: [], core_types: [], subtypes: [] },
    ...overrides,
  });
}

describe("buildPTSources", () => {
  it("returns empty array when there is no ModifyPT bucket", () => {
    const attribution: ObjectAttribution = { by_layer: {} };
    const deref = { objects: {}, transientContinuousEffects: [] };
    expect(buildPTSources(attribution, 1, deref)).toEqual([]);
  });

  it("aggregates AddPower and AddToughness from a single static source", () => {
    // Lord (id=10) has a single StaticDefinition with two modifications:
    // AddPower{+1} and AddToughness{+1}. The target (id=1) gets both.
    const lord = makeObject({
      id: 10,
      name: "Lord",
      static_definitions: [
        {
          modifications: [
            { type: "AddPower", value: 1 },
            { type: "AddToughness", value: 1 },
          ],
        },
      ],
    });
    const attribution: ObjectAttribution = {
      by_layer: {
        ModifyPT: [
          { type: "Static", data: { source: 10, def_index: 0, mod_index: 0 } },
          { type: "Static", data: { source: 10, def_index: 0, mod_index: 1 } },
        ],
      },
    };
    const deref = {
      objects: buildObjectMap(lord),
      transientContinuousEffects: [],
    };
    const sources = buildPTSources(attribution, 1, deref);
    expect(sources).toHaveLength(1);
    expect(sources[0]).toEqual({
      sourceName: "Lord",
      deltaPower: 1,
      deltaToughness: 1,
    });
  });

  it("keeps multiple sources separate (anthem stacking)", () => {
    const anthemA = makeObject({
      id: 20,
      name: "Anthem A",
      static_definitions: [
        {
          modifications: [
            { type: "AddPower", value: 1 },
            { type: "AddToughness", value: 1 },
          ],
        },
      ],
    });
    const anthemB = makeObject({
      id: 21,
      name: "Anthem B",
      static_definitions: [
        {
          modifications: [{ type: "AddPower", value: 2 }],
        },
      ],
    });
    const attribution: ObjectAttribution = {
      by_layer: {
        ModifyPT: [
          { type: "Static", data: { source: 20, def_index: 0, mod_index: 0 } },
          { type: "Static", data: { source: 20, def_index: 0, mod_index: 1 } },
          { type: "Static", data: { source: 21, def_index: 0, mod_index: 0 } },
        ],
      },
    };
    const deref = {
      objects: buildObjectMap(anthemA, anthemB),
      transientContinuousEffects: [],
    };
    const sources = buildPTSources(attribution, 1, deref);
    expect(sources).toHaveLength(2);
    expect(sources).toContainEqual({
      sourceName: "Anthem A",
      deltaPower: 1,
      deltaToughness: 1,
    });
    expect(sources).toContainEqual({
      sourceName: "Anthem B",
      deltaPower: 2,
      deltaToughness: 0,
    });
  });

  it("resolves transient effects (Giant Growth pattern)", () => {
    const tce: TransientContinuousEffect = {
      id: 7,
      source_id: 99,
      controller: 0,
      timestamp: 1,
      source_name: "Giant Growth",
      modifications: [
        { type: "AddPower", value: 3 },
        { type: "AddToughness", value: 3 },
      ],
    };
    const attribution: ObjectAttribution = {
      by_layer: {
        ModifyPT: [
          { type: "Transient", data: { id: 7, mod_index: 0 } },
          { type: "Transient", data: { id: 7, mod_index: 1 } },
        ],
      },
    };
    const sources = buildPTSources(attribution, 1, {
      objects: {},
      transientContinuousEffects: [tce],
    });
    expect(sources).toEqual([
      { sourceName: "Giant Growth", deltaPower: 3, deltaToughness: 3 },
    ]);
  });

  it("filters out self-grants (a creature's own +N static)", () => {
    const self = makeObject({
      id: 1,
      name: "Self",
      static_definitions: [
        {
          modifications: [{ type: "AddPower", value: 1 }],
        },
      ],
    });
    const attribution: ObjectAttribution = {
      by_layer: {
        ModifyPT: [
          { type: "Static", data: { source: 1, def_index: 0, mod_index: 0 } },
        ],
      },
    };
    expect(
      buildPTSources(attribution, 1, {
        objects: { "1": self },
        transientContinuousEffects: [],
      }),
    ).toEqual([]);
  });

  it("ignores non-PT modifications in the ModifyPT bucket (defensive)", () => {
    const source = makeObject({
      id: 30,
      name: "Mystery",
      static_definitions: [
        {
          modifications: [{ type: "AddDynamicPower", quantity: "stuff" }],
        },
      ],
    });
    const attribution: ObjectAttribution = {
      by_layer: {
        ModifyPT: [
          { type: "Static", data: { source: 30, def_index: 0, mod_index: 0 } },
        ],
      },
    };
    expect(
      buildPTSources(attribution, 1, {
        objects: { "30": source },
        transientContinuousEffects: [],
      }),
    ).toEqual([]);
  });
});

describe("formatPTDelta", () => {
  it("signs each component independently", () => {
    expect(
      formatPTDelta({ sourceName: "X", deltaPower: 1, deltaToughness: 1 }),
    ).toBe("+1/+1");
    expect(
      formatPTDelta({ sourceName: "X", deltaPower: -1, deltaToughness: 2 }),
    ).toBe("-1/+2");
    expect(
      formatPTDelta({ sourceName: "X", deltaPower: 0, deltaToughness: -3 }),
    ).toBe("+0/-3");
  });
});

describe("buildGrantedKeywordSources still works with refactored helper", () => {
  it("returns keyword → source map and excludes self-grants", () => {
    const lord = makeObject({
      id: 10,
      name: "Lord",
      static_definitions: [
        {
          modifications: [{ type: "AddKeyword", keyword: "Flying" }],
        },
      ],
    });
    const attribution: ObjectAttribution = {
      by_layer: {
        Ability: [
          { type: "Static", data: { source: 10, def_index: 0, mod_index: 0 } },
        ],
      },
    };
    const map = buildGrantedKeywordSources(attribution, 1, {
      objects: buildObjectMap(lord),
      transientContinuousEffects: [],
    });
    expect(map.get("Flying")).toBe("Lord");
  });
});

describe("keyword sources for exact keywords", () => {
  const memorial = (keywords: unknown[]) => makeObject({
    id: 10,
    name: "Akroma's Memorial",
    static_definitions: [{ modifications: keywords.map((keyword) => ({ type: "AddKeyword", keyword })) }],
  });
  const refs = (count: number): ObjectAttribution => ({
    by_layer: { Ability: Array.from({ length: count }, (_, index) => ({ type: "Static", data: { source: 10, def_index: 0, mod_index: index } })) },
  });
  const sources = (keywords: unknown[]) => buildGrantedKeywordSources(refs(keywords.length), 1, {
    objects: buildObjectMap(memorial(keywords)),
    transientContinuousEffects: [],
  });

  it("names the source of the exact granted keyword and not of a same-named one", () => {
    const red = { Protection: { Color: "Red" } };
    const blue = { Protection: { Color: "Blue" } };
    const map = sources(["Flying", red]);
    expect(lookupKeywordSource(map, red, [blue, red])).toBe("Akroma's Memorial");
    // A printed Protection from blue is not the granted red one, and two keywords share the name.
    expect(lookupKeywordSource(map, blue, [blue, red])).toBeUndefined();
  });

  it("falls back to the lone grant of a name when the engine baked a chosen parameter into the keyword", () => {
    // The static grants "protection from the chosen color"; the object holds the resolved color.
    const map = sources([{ Protection: "ChosenColor" }]);
    expect(lookupKeywordSource(map, { Protection: { Color: "Green" } }, ["Flying", { Protection: { Color: "Green" } }]))
      .toBe("Akroma's Memorial");
  });

  it("does not guess between two grants of one name", () => {
    const map = sources([{ Protection: { Color: "Black" } }, { Protection: { Color: "Red" } }]);
    expect(lookupKeywordSource(map, { Protection: { Color: "White" } }, [{ Protection: { Color: "White" } }])).toBeUndefined();
  });

  it("has no source without attribution", () => {
    expect(lookupKeywordSource(undefined, "Flying", ["Flying"])).toBeUndefined();
  });
});

describe("resolved chosen-color keyword sources", () => {
  const source = "Benevolent Blessing";
  const red = { Protection: { Color: "Red" } } as const;
  const blue = { Protection: { Color: "Blue" } } as const;
  const green = { Protection: { Color: "Green" } } as const;
  it.each<{ label: string; secondSource: string; keywords: Keyword[]; expected: string | undefined }>([
    { label: "all grants agree", secondSource: source, keywords: [red, blue], expected: source },
    { label: "different source names", secondSource: "Another source", keywords: [red, blue], expected: undefined },
    { label: "one printed keyword", secondSource: source, keywords: [red, blue, green], expected: undefined },
  ])("resolves the name fallback with $label", ({ secondSource, keywords, expected }) => {
    const objects = [source, secondSource].map((name, index) => makeObject({
      id: 10 + index,
      name,
      static_definitions: [{ modifications: [{ type: "AddKeyword", keyword: { Protection: "ChosenColor" } }] }],
    }));
    const attribution: ObjectAttribution = {
      by_layer: { Ability: objects.map(({ id }) => ({ type: "Static", data: { source: id, def_index: 0, mod_index: 0 } })) },
    };
    const map = buildGrantedKeywordSources(attribution, 1, { objects: buildObjectMap(...objects), transientContinuousEffects: [] });
    for (const keyword of keywords) expect(lookupKeywordSource(map, keyword, keywords)).toBe(expected);
  });
});
