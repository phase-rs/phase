import { describe, expect, it } from "vitest";

import type { GameLogEntry, LogImportance } from "../../adapter/types";
import {
  filterLogByView,
  importanceClass,
  joinRows,
  logPresentation,
  logRuns,
  timelineRows,
} from "../logFormatting";

function entry(
  importance: LogImportance,
  overrides: Partial<GameLogEntry> = {},
): GameLogEntry {
  return {
    seq: 1,
    turn: 1,
    phase: "PreCombatMain",
    category: "Stack",
    segments: [{ type: "Text", value: "event" }],
    presentation: { importance, tone: "Neutral", boundary: "None", visibility: "Public" },
    ...overrides,
  };
}

describe("game log presentation", () => {
  it("uses one detail/neutral/non-boundary fallback for legacy entries", () => {
    const legacy = { ...entry("Essential"), presentation: undefined };
    expect(logPresentation(legacy)).toEqual({ importance: "Detail", tone: "Neutral", boundary: "None", visibility: "Public" });
    expect(filterLogByView([legacy], "timeline")).toEqual([]);
    expect(filterLogByView([legacy], "details")).toEqual([legacy]);
    expect(filterLogByView([legacy], "diagnostics")).toEqual([legacy]);
  });

  it("filters typed importance without interpreting English segments", () => {
    const entries = [entry("Essential"), entry("Context", { seq: 2 }), entry("Detail", { seq: 3 }), entry("Diagnostic", { seq: 4, category: "Debug" })];
    expect(filterLogByView(entries, "timeline").map((value) => value.seq)).toEqual([1, 2]);
    expect(filterLogByView(entries, "details").map((value) => value.seq)).toEqual([1, 2, 3]);
    expect(filterLogByView(entries, "diagnostics").map((value) => value.seq)).toEqual([1, 2, 3, 4]);
    expect(filterLogByView(entries, "timeline", new Set(["Debug"]))).toEqual([entries[3]]);

    const boundary = entry("Context", {
      seq: 5,
      category: "Turn",
      presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" },
    });
    expect(filterLogByView([boundary, entries[0]], "timeline", new Set(["Stack"]))).toEqual([
      boundary,
      entries[0],
    ]);
  });

  it("requires an explicit diagnostics opt-in for hidden information", () => {
    const hidden = entry("Detail", {
      presentation: { importance: "Detail", tone: "Neutral", boundary: "None", visibility: "HiddenInformation" },
    });

    expect(filterLogByView([hidden], "diagnostics")).toEqual([]);
    expect(filterLogByView([hidden], "diagnostics", null, true)).toEqual([hidden]);
    expect(filterLogByView([hidden], "details", null, true)).toEqual([]);
  });

  it("coalesces retained boundaries and never creates a turn-zero divider", () => {
    const rows = timelineRows([
      entry("Context", { seq: 1, turn: 1, phase: "Untap", category: "Turn", presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" } }),
      entry("Context", { seq: 2, turn: 1, phase: "Upkeep", category: "Turn", presentation: { importance: "Context", tone: "Neutral", boundary: "Phase", visibility: "Public" } }),
      entry("Essential", { seq: 3, turn: 1 }),
      entry("Context", { seq: 4, turn: 0, category: "Turn", presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" } }),
      entry("Essential", { seq: 5, turn: 0 }),
      entry("Essential", { seq: 6, turn: 1 }),
    ]);
    expect(rows).toHaveLength(4);
    expect(rows[0]).toMatchObject({ type: "divider", divider: { seq: 2, turn: 1, phase: "Upkeep" } });
    expect(rows.filter((row) => row.type === "divider")).toHaveLength(1);
  });

  it("retains each nonzero standalone boundary in order only for an explicit drill-down", () => {
    const firstBoundary = entry("Context", {
      category: "Turn",
      phase: "Upkeep",
      presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" },
    });
    const secondBoundary = entry("Context", {
      seq: 2,
      turn: 2,
      category: "Turn",
      phase: "Draw",
      presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" },
    });

    expect(timelineRows([firstBoundary, secondBoundary])).toEqual([]);
    expect(timelineRows([firstBoundary, secondBoundary], true)).toEqual([
      {
        type: "divider",
        divider: {
          seq: 1,
          turn: 1,
          phase: "Upkeep",
          boundary: "Turn",
          turnSegments: firstBoundary.segments,
        },
      },
      {
        type: "divider",
        divider: {
          seq: 2,
          turn: 2,
          phase: "Draw",
          boundary: "Turn",
          turnSegments: secondBoundary.segments,
        },
      },
    ]);
    expect(timelineRows([{ ...firstBoundary, turn: 0 }], true)).toEqual([]);
  });

  it("does not carry an adjacent turn heading across games", () => {
    const rows = timelineRows([
      entry("Context", { seq: 1, game_number: 1, category: "Turn", presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" } }),
      entry("Context", { seq: 2, game_number: 2, category: "Turn", presentation: { importance: "Context", tone: "Neutral", boundary: "Phase", visibility: "Public" } }),
      entry("Essential", { seq: 3, game_number: 2 }),
    ]);
    expect(rows[0]).toMatchObject({ type: "divider", divider: { gameNumber: 2, turnSegments: null } });
  });

  it("keeps a unique key per row when a category filter splits joined rows", () => {
    const added = (seq: number) => entry("Context", {
      seq,
      category: "State",
      segments: [{ type: "Text", value: "A counter is added" }],
    });
    const evolved = (seq: number, text: string) => entry("Detail", {
      seq,
      category: "State",
      segments: [{ type: "Text", value: text }],
    });
    const history = [added(1), added(2), evolved(3, "Evolved"), added(4), evolved(5, "Evolved again")];
    const runs = logRuns(filterLogByView(history, "timeline"));
    const shown = joinRows(
      timelineRows(filterLogByView(history, "timeline", new Set(["State"])), true),
      runs,
    );
    expect(shown.map((row) => row.type === "entry" ? [row.key, row.count] : null))
      .toEqual([[1, 2], [3, 1], [4, 1], [5, 1]]);
  });

  it("joins anonymous damage rows only when they share a source object", () => {
    const damage = (seq: number, object_id: number) => entry("Essential", {
      seq,
      category: "Combat",
      segments: [
        { type: "CardName", value: { name: "", object_id } },
        { type: "Text", value: " deals " },
        { type: "Number", value: 2 },
        { type: "Text", value: " damage to " },
        { type: "PlayerName", value: { name: "Ann", player_id: 0 } },
      ],
    });

    expect([...logRuns([damage(1, 10), damage(2, 11), damage(3, 11)]).values()]).toEqual([1, 2, 2]);
  });

  it("keeps identical text with different presentation in separate runs", () => {
    const standard = entry("Essential");
    const contextual = entry("Context", { seq: 2 });
    const negative = entry("Context", {
      seq: 3,
      presentation: { importance: "Context", tone: "Negative", boundary: "None", visibility: "Public" },
    });
    expect([...logRuns([standard, contextual, negative]).values()]).toEqual([1, 2, 3]);
  });

  it("uses typed importance for text hierarchy", () => {
    expect(importanceClass("Essential")).toBe("text-gray-100");
    expect(importanceClass("Context")).toBe("text-gray-200");
    expect(importanceClass("Detail")).toBe("text-gray-300");
    expect(importanceClass("Diagnostic")).toBe("text-gray-400");
  });
});
