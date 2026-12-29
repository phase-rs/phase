import { describe, expect, it } from "vitest";

import { BRACKET_AXES, isBracketEstimate, isComboDeclaration } from "../bracketEstimate";

function estimate() {
  return {
    tier: "upgraded",
    axes: {
      game_changers: { count: 1, contributing: ["Smothering Tithe"] },
      permanent_fast_mana: { count: 0, contributing: [] },
      mass_land_denial: { count: 0, contributing: [] },
      extra_turns: { count: 0, contributing: [] },
      efficient_tutors: { count: 0, contributing: [] },
    },
    checks: [
      {
        axis: "game_changers",
        comparator: "GE",
        threshold: 1,
        floor: "upgraded",
        observed: 1,
        outcome: { kind: "fired" },
        official_line: "Bracket 1 and 2 decks exclude Game Changers.",
        source_document: "MTG Commander Format — Game Changers",
        source_published: "2026-02-09",
        source_url: "https://magic.wizards.com/en/formats/commander",
        evidence: ["Smothering Tithe"],
      },
    ],
    coverage: { counted: 2, resolved: 2, unresolved: [], confidence: "complete" },
    data_version: "test-1",
    declaration: null,
    combo_barometer: { declaration: { kind: "undeclared" }, floor: null },
    barometers: {
      game_changers: "engine",
      extra_turns: "engine",
      mass_land_denial: "engine",
      two_card_combos: "unanswered",
    },
    explanation: { why: [], steps: [] },
  };
}

const card = (name: string, role = "deck") => ({ name, role });
const explainedCombo = () => ({
  pieces: [card("Heliod, Sun-Crowned"), card("Walking Ballista", "commander")],
  outcomes: [{ kind: "wins" }, { kind: "unbounded", resource: "damage" }],
  assemble_cost: 6,
});
const reason = (source: unknown, cuts: unknown[]) => ({
  floor: "upgraded",
  source,
  official_line: "line",
  source_document: "doc",
  source_published: "2026-02-09",
  source_url: "https://example.test",
  cuts,
});

/** A B4 estimate whose Mox Diamond and Chrome Mox count on both the Game
 * Changers and the Permanent Fast Mana axes. */
function pfmEstimate() {
  const fastMana = ["Mox Diamond", "Chrome Mox"];
  const fastManaCards = fastMana.map((name) => card(name));
  const why = [
    reason(
      {
        kind: "card_rule",
        axis: "permanent_fast_mana",
        comparator: "GE",
        threshold: 1,
        observed: 2,
        tier_below: "upgraded",
        allowed_below: 0,
        cards: fastManaCards,
        combos: [],
      },
      [{ kind: "remove_cards", count: 2, from: fastManaCards }],
    ),
  ];
  return {
    ...estimate(),
    tier: "optimized",
    axes: {
      ...estimate().axes,
      game_changers: { count: 2, contributing: fastMana },
      permanent_fast_mana: { count: 2, contributing: fastMana },
    },
    checks: [
      {
        axis: "permanent_fast_mana",
        comparator: "GE",
        threshold: 1,
        floor: "optimized",
        observed: 2,
        outcome: { kind: "fired" },
        official_line:
          "Bracket 3: 0 - 3 Game Changers, none from the Permanent Fast Mana category",
        source_document: "MTG Commander Format",
        source_published: "2026-12-14",
        source_url: "https://magic.wizards.com/en/formats/commander",
        evidence: fastMana,
      },
    ],
    declaration: { kind: "below_floor", floor: "optimized", raised_by: ["permanent_fast_mana"] },
    explanation: { why, steps: [] },
  };
}

describe("BRACKET_AXES", () => {
  it("mirrors the engine's BracketAxis order", () => {
    expect(BRACKET_AXES).toEqual([
      "game_changers",
      "permanent_fast_mana",
      "mass_land_denial",
      "extra_turns",
      "efficient_tutors",
    ]);
  });
});

describe("isBracketEstimate", () => {
  it("rejects a payload without the permanent_fast_mana reading", () => {
    const value = estimate();
    expect(isBracketEstimate(value)).toBe(true);
    delete (value.axes as Partial<typeof value.axes>).permanent_fast_mana;
    expect(isBracketEstimate(value)).toBe(false);
  });

  it("accepts permanent_fast_mana wherever an axis appears", () => {
    expect(isBracketEstimate(pfmEstimate())).toBe(true);
  });

  it("rejects an axis name the engine does not emit", () => {
    const value = pfmEstimate();
    (value.checks[0] as { axis: string }).axis = "fast_mana";
    expect(isBracketEstimate(value)).toBe(false);
  });

  it("accepts an explanation with every reason and cut kind", () => {
    const sources = [
      {
        kind: "card_rule",
        axis: "game_changers",
        comparator: "GE",
        threshold: 1,
        observed: 2,
        tier_below: "core",
        allowed_below: 0,
        cards: [card("Smothering Tithe")],
        combos: [explainedCombo()],
      },
      { kind: "combo_floor", trigger: { kind: "standalone_two_card" }, combos: [explainedCombo()] },
      { kind: "owner_combo_answer", declaration: { kind: "intended", window: "early_game" } },
    ];
    const cuts = [
      { kind: "remove_cards", count: 1, from: [card("Smothering Tithe")] },
      { kind: "break_combo", combo: explainedCombo(), remove_one_of: [card("Walking Ballista", "commander")] },
      { kind: "replace_commander", count: 1, of: [card("Kenrith", "commander")] },
      { kind: "change_combo_answer" },
    ];
    const why = sources.map((source) => reason(source, cuts));
    expect(
      isBracketEstimate({
        ...estimate(),
        explanation: { why, steps: [{ lands_on: "core", reasons: why }] },
      }),
    ).toBe(true);
  });

  it("rejects an explanation with an unknown cut kind", () => {
    const why = [reason({ kind: "owner_combo_answer", declaration: { kind: "undeclared" } }, [{ kind: "remove_some" }])];
    expect(isBracketEstimate({ ...estimate(), explanation: { why, steps: [] } })).toBe(false);
  });

  it("rejects a card with an unknown role", () => {
    const why = [
      reason({ kind: "combo_floor", trigger: { kind: "standalone_two_card" }, combos: [] }, [
        { kind: "remove_cards", count: 1, from: [card("Sol Ring", "sideboard")] },
      ]),
    ];
    expect(isBracketEstimate({ ...estimate(), explanation: { why, steps: [] } })).toBe(false);
  });

  it("rejects an estimate without an explanation", () => {
    const { explanation: _explanation, ...rest } = estimate();
    expect(isBracketEstimate(rest)).toBe(false);
  });

  it("accepts an estimate without the 61-08 combo fields", () => {
    expect(isBracketEstimate(estimate())).toBe(true);
  });

  it("accepts a full combo estimate", () => {
    const combo = {
      pieces: [
        { key: "heliod-sun-crowned", display: "Heliod, Sun-Crowned", zone: "library" },
        { key: "walking-ballista", display: "Walking Ballista", zone: "command_zone" },
      ],
      relevance: "standalone",
      cardinality: "arguably_two_card",
      assemble_cost: 6,
      popularity: 42,
      outcomes: [{ kind: "wins" }, { kind: "unbounded", resource: "damage" }],
      axes: ["mass_land_denial"],
      source: "combo_pair",
    };
    expect(
      isBracketEstimate({
        ...estimate(),
        axes: {
          ...estimate().axes,
          mass_land_denial: {
            count: 1,
            contributing: ["Heliod, Sun-Crowned", "Walking Ballista"],
            combo_pairs: [["Heliod, Sun-Crowned", "Walking Ballista"]],
          },
        },
        combos: [combo],
        combo_checks: [
          {
            trigger: {
              kind: "early_two_card",
              reading: "including_arguable",
              assemble_ceiling: 6,
            },
            floor: "optimized",
            outcome: { kind: "fired" },
            official_line: "No intentional early-game two-card infinite combos.",
            source_document: "Introducing Commander Brackets Beta",
            source_published: "2025-02-11",
            source_url: "https://example.com/brackets",
            evidence: [combo],
          },
        ],
        combo_coverage: "measured",
        combo_provenance: {
          snapshot_date: "2026-09-01",
          table_version: "combo-1",
          attribution: "Commander Spellbook",
          card_pool_version: "pool-1",
          filtered: {
            not_commander_legal: 1,
            not_ok: 2,
            template: 3,
            one_card: 4,
            three_or_more: 5,
            unknown_card: 6,
            irrelevant: 7,
            kept: 8,
            multi_zone_pieces: 9,
            duplicate_pair: 10,
          },
          omitted: ["prerequisite_text", "result_text", "unmodeled_result_classes"],
        },
        declaration: {
          kind: "below_floor",
          floor: "optimized",
          raised_by: [],
          raised_by_combo_floor: { kind: "standalone_two_card" },
        },
      }),
    ).toBe(true);
  });

  it("rejects a combo match with an unknown outcome kind", () => {
    expect(
      isBracketEstimate({
        ...estimate(),
        combos: [
          {
            pieces: [
              { key: "a", display: "A", zone: "library" },
              { key: "b", display: "B", zone: "anywhere" },
            ],
            relevance: "contextual",
            cardinality: "definitely_two_card",
            assemble_cost: 2,
            popularity: 1,
            outcomes: [{ kind: "loops" }],
            axes: [],
            source: "combo_pair",
          },
        ],
      }),
    ).toBe(false);
  });

  it("accepts the new shape and rejects the old", () => {
    const current = estimate();
    expect(isBracketEstimate(current)).toBe(true);
    expect(
      isBracketEstimate({
        tier: "upgraded",
        axes: {
          game_changers: { count: 1, cap_at_tier: 3, contributing: ["Smothering Tithe"] },
          mass_land_denial: { count: 0, cap_at_tier: 0, contributing: [] },
          extra_turns: { count: 0, cap_at_tier: null, contributing: [] },
          efficient_tutors: { count: 0, cap_at_tier: null, contributing: [] },
        },
        violations: {},
        data_version: "test-1",
      }),
    ).toBe(false);
  });

  it("rejects a missing axis", () => {
    const value = estimate();
    delete (value.axes as Partial<typeof value.axes>).mass_land_denial;
    expect(isBracketEstimate(value)).toBe(false);
  });

  it("rejects an invalid check outcome", () => {
    const value = estimate();
    (value.checks[0] as { outcome: unknown }).outcome = { kind: "unknown" };
    expect(isBracketEstimate(value)).toBe(false);
  });

  it("rejects a non-string contributing card", () => {
    const value = estimate();
    (value.axes.game_changers as { contributing: unknown[] }).contributing = [1];
    expect(isBracketEstimate(value)).toBe(false);
  });

  it("accepts a null declaration", () => {
    expect(isBracketEstimate({ ...estimate(), declaration: null })).toBe(true);
  });

  it("accepts a valid below-floor declaration", () => {
    expect(
      isBracketEstimate({
        ...estimate(),
        declaration: {
          kind: "below_floor",
          floor: "optimized",
          raised_by: ["mass_land_denial"],
        },
      }),
    ).toBe(true);
  });

  it("accepts a payload with the declaration field absent", () => {
    const value = estimate();
    delete (value as Partial<typeof value>).declaration;
    expect(isBracketEstimate(value)).toBe(true);
  });

  it("rejects an unknown declaration kind", () => {
    expect(
      isBracketEstimate({ ...estimate(), declaration: { kind: "nonsense" } }),
    ).toBe(false);
  });

  it("accepts the combo barometer fields and their absence", () => {
    expect(isBracketEstimate(estimate())).toBe(true);
    const legacy = estimate();
    delete (legacy as Partial<typeof legacy>).combo_barometer;
    delete (legacy as Partial<typeof legacy>).barometers;
    expect(isBracketEstimate(legacy)).toBe(true);
  });

  it("rejects an invalid barometer authority", () => {
    expect(
      isBracketEstimate({
        ...estimate(),
        barometers: { two_card_combos: "guessed" },
      }),
    ).toBe(false);
  });

  it("rejects an invalid intended combo window", () => {
    expect(isComboDeclaration({ kind: "intended", window: "soon" })).toBe(false);
  });
});
