import { act, cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type {
  DraftCardInstance,
  DraftPoolColorCounts,
  DraftWorkspaceDeckAnalysis,
  DraftWorkspaceDeckRequest,
} from "../../../adapter/draft-adapter";
import { DraftPicksSummary } from "../workspace/DraftPicksSummary";

const engine = vi.hoisted(() => ({ analyze: vi.fn() }));
vi.mock("../../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../adapter/draft-adapter")>(),
  analyzeWorkspaceDeck: engine.analyze,
}));
afterEach(() => {
  cleanup();
  engine.analyze.mockReset();
});

function pick(instanceId: string, name: string): DraftCardInstance {
  return {
    instance_id: instanceId, name, set_code: "TST", collector_number: "1",
    rarity: "common", colors: [], cmc: 0, type_line: "",
  };
}

const NO_COLORS: DraftPoolColorCounts = { white: 0, blue: 0, black: 0, red: 0, green: 0 };

/**
 * An answer unlike anything the picks' own fields say, so a number that shows
 * can only be the engine's.
 */
function answer(creatures: number, spells: number, curve: number[]): DraftWorkspaceDeckAnalysis {
  return {
    additions: [], total: creatures + spells, basic_land_ids: [], basic_land_count: 0, stack_counts: [],
    virtual_spells: [], nonbasic_physical_deck_ids: [], removable_virtual_ids: [], unresolved_ids: [], land_ids: [],
    statistics: {
      lands: 0, spells: creatures + spells, basic_lands: 0, curve, mean_mana_value: 0, type_rows: [],
      color_pips: [0, 0, 0, 0, 0],
      color_sources: [0, 0, 0, 0, 0],
    },
    // The engine leaves out a section that holds no card.
    sections: [
      { kind: "creatures", rows: [], count: creatures },
      { kind: "noncreature_spells", rows: [], count: spells },
    ],
  };
}

const typeCount = (kind: string) => document.querySelector(`[data-picks-type="${kind}"] dd`)!.textContent;
const curveCounts = () => screen.queryAllByRole("meter").map((meter) => Number(meter.getAttribute("aria-valuenow")));

describe("DraftPicksSummary", () => {
  it("shows the engine's type counts, curve and color counts for every pick", async () => {
    engine.analyze.mockResolvedValue(answer(4, 3, [0, 2, 1, 3, 0, 0, 1]));
    const pool = [pick("a", "Alpha"), pick("b", "Beta")];
    render(<DraftPicksSummary pool={pool} colorCounts={{ ...NO_COLORS, blue: 2, red: 1 }} />);

    const summary = await screen.findByRole("region", { name: "Your picks" });
    expect(await within(summary).findAllByRole("meter")).toHaveLength(7);
    expect([typeCount("creatures"), typeCount("noncreature_spells"), typeCount("lands")]).toEqual(["4", "3", "0"]);
    expect(curveCounts()).toEqual([0, 2, 1, 3, 0, 0, 1]);
    expect(within(summary).getByRole("listitem", { name: "Blue: 2" })).toBeInTheDocument();
    expect(within(summary).getByRole("listitem", { name: "Red: 1" })).toBeInTheDocument();
    expect(within(summary).getByRole("listitem", { name: "White: 0" })).toBeInTheDocument();
    expect(engine.analyze).toHaveBeenCalledExactlyOnceWith({
      physical_deck: pool, virtual_deck: [], authorized_addition_names: [],
    } satisfies DraftWorkspaceDeckRequest);
  });

  it("asks once per pick and never shows an earlier pick's reading beside the new colors", async () => {
    engine.analyze.mockResolvedValueOnce(answer(1, 0, [0, 1, 0, 0, 0, 0, 0]));
    const first = [pick("a", "Alpha")];
    const { rerender } = render(<DraftPicksSummary pool={first} colorCounts={{ ...NO_COLORS, white: 1 }} />);
    await screen.findAllByRole("meter");
    // A re-delivered view with the same picks asks nothing.
    rerender(<DraftPicksSummary pool={[...first]} colorCounts={{ ...NO_COLORS, white: 1 }} />);
    expect(engine.analyze).toHaveBeenCalledTimes(1);
    expect(typeCount("creatures")).toBe("1");

    let resolve!: (next: DraftWorkspaceDeckAnalysis) => void;
    engine.analyze.mockReturnValueOnce(new Promise((settle) => { resolve = settle; }));
    // The second pick changes a color and a type; its reading is still on the way.
    rerender(<DraftPicksSummary pool={[...first, pick("b", "Beta")]} colorCounts={{ ...NO_COLORS, white: 1, blue: 1 }} />);
    expect(engine.analyze).toHaveBeenCalledTimes(2);
    expect(screen.getByRole("listitem", { name: "Blue: 1" })).toBeInTheDocument();
    expect([typeCount("creatures"), typeCount("noncreature_spells"), typeCount("lands")])
      .toEqual(["\u2014", "\u2014", "\u2014"]);
    expect(curveCounts()).toEqual([]);
    expect(screen.getByRole("status")).toHaveTextContent("Reading your picks…");

    await act(async () => resolve(answer(1, 1, [0, 1, 1, 0, 0, 0, 0])));
    expect([typeCount("creatures"), typeCount("noncreature_spells"), typeCount("lands")]).toEqual(["1", "1", "0"]);
    expect(curveCounts()).toEqual([0, 1, 1, 0, 0, 0, 0]);
  });

  it("withholds the counts and curve when the card data fails, and recovers with the next pick", async () => {
    engine.analyze.mockRejectedValueOnce(new Error("offline"));
    const { rerender } = render(<DraftPicksSummary pool={[pick("a", "Alpha")]} colorCounts={{ ...NO_COLORS, green: 1 }} />);
    expect(screen.getByRole("status")).toHaveTextContent("Reading your picks…");
    expect(await screen.findByText("Pick statistics are unavailable.")).toBeInTheDocument();
    expect(typeCount("creatures")).toBe("\u2014");
    expect(screen.getByRole("listitem", { name: "Green: 1" })).toBeInTheDocument();

    let resolve!: (next: DraftWorkspaceDeckAnalysis) => void;
    engine.analyze.mockReturnValueOnce(new Promise((settle) => { resolve = settle; }));
    rerender(<DraftPicksSummary pool={[pick("a", "Alpha"), pick("b", "Beta")]} colorCounts={NO_COLORS} />);
    // The new request is pending, not failed.
    expect(screen.getByRole("status")).toHaveTextContent("Reading your picks…");
    expect(screen.queryByText("Pick statistics are unavailable.")).not.toBeInTheDocument();

    await act(async () => resolve(answer(2, 0, [0, 2, 0, 0, 0, 0, 0])));
    expect(await screen.findAllByRole("meter")).toHaveLength(7);
    expect(typeCount("creatures")).toBe("2");
  });

  it("shows no partial count while the engine cannot classify a pick", async () => {
    engine.analyze.mockResolvedValue({ ...answer(3, 1, []), statistics: null, unresolved_ids: ["a"] });
    render(<DraftPicksSummary pool={[pick("a", "Alpha")]} colorCounts={NO_COLORS} />);
    expect(await screen.findByText("Pick statistics are unavailable.")).toBeInTheDocument();
    expect(typeCount("creatures")).toBe("\u2014");
    expect(curveCounts()).toEqual([]);
  });
});
