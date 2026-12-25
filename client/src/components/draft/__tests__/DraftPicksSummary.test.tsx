import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type {
  DraftCardInstance,
  DraftPickPreviewAnalysis,
  DraftPickPreviewRequest,
  DraftPoolColorCounts,
  DraftWorkspaceDeckAnalysis,
  DraftWorkspaceDeckRequest,
} from "../../../adapter/draft-adapter";
import { DraftPicksInlineCurve, DraftPicksSummary } from "../workspace/DraftPicksSummary";
import { resolveCandidatePackCards } from "../workspace/useWorkspaceDeckAnalysis";

const engine = vi.hoisted(() => ({ analyze: vi.fn(), preview: vi.fn() }));
vi.mock("../../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../adapter/draft-adapter")>(),
  analyzeWorkspaceDeck: engine.analyze,
  analyzePickPreview: engine.preview,
}));
afterEach(() => {
  cleanup();
  engine.analyze.mockReset();
  engine.preview.mockReset();
});

function pick(instanceId: string, name: string, colors: string[] = []): DraftCardInstance {
  return {
    instance_id: instanceId, name, set_code: "TST", collector_number: "1",
    rarity: "common", colors, cmc: 0, type_line: "",
  };
}

const NO_COLORS: DraftPoolColorCounts = { white: 0, blue: 0, black: 0, red: 0, green: 0 };

/**
 * An answer unlike anything the picks' own fields say, so a number that shows
 * can only be the engine's.
 */
function answer(
  creatures: number,
  spells: number,
  curve: number[],
  extra?: Partial<NonNullable<DraftWorkspaceDeckAnalysis["statistics"]>>,
): DraftWorkspaceDeckAnalysis {
  return {
    additions: [], total: creatures + spells, basic_land_ids: [], basic_land_count: 0, stack_counts: [],
    virtual_spells: [], nonbasic_physical_deck_ids: [], removable_virtual_ids: [], unresolved_ids: [], land_ids: [],
    statistics: {
      lands: 0, spells: creatures + spells, basic_lands: 0, curve, mean_mana_value: 0, type_rows: [],
      color_pips: [0, 0, 0, 0, 0],
      color_counts: { ...NO_COLORS },
      ...extra,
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

  it("previews engine-supplied signed deltas including negative curve, type, and color changes", async () => {
    const librarian: DraftCardInstance = {
      ...pick("lib-1", "Cogwork Librarian", ["W"]),
      cmc: 4,
      draft_effect: "additional_pick",
    };
    const shock = pick("cand-1", "Shock", ["R"]);
    const bolt = pick("cand-2", "Lightning Bolt", ["R"]);
    const baseAnswer = answer(1, 0, [0, 0, 0, 0, 1, 0, 0], {
      mean_mana_value: 4.0,
      color_pips: [1, 0, 0, 0, 0],
      color_counts: { ...NO_COLORS, white: 1 },
    });
    const projectedAnswer = answer(0, 2, [0, 2, 0, 0, 0, 0, 0], {
      mean_mana_value: 1.0,
      color_pips: [0, 0, 0, 2, 0],
      color_counts: { ...NO_COLORS, red: 2 },
    });
    engine.analyze.mockResolvedValue(baseAnswer);
    engine.preview.mockResolvedValue({
      projected: projectedAnswer,
      impact: {
        curve_deltas: [0, 2, 0, 0, -1, 0, 0],
        section_deltas: [
          { kind: "creatures", delta: -1 },
          { kind: "noncreature_spells", delta: 2 },
          { kind: "lands", delta: 0 },
        ],
        color_deltas: { white: -1, blue: 0, black: 0, red: 2, green: 0 },
        mean_mana_value: 1.0,
        mean_mana_value_delta: -3.0,
      },
    } satisfies DraftPickPreviewAnalysis);

    render(
      <DraftPicksSummary
        pool={[librarian]}
        colorCounts={{ ...NO_COLORS, white: 1 }}
        candidateCards={[shock, bolt]}
        activatedEffectIds={["lib-1"]}
      />,
    );

    const summary = await screen.findByRole("region", { name: "Your picks" });
    await screen.findByText("\u21921.0");
    expect(summary.querySelector('[data-picks-type-delta="creatures"]')).toHaveTextContent("-1");
    expect(summary.querySelector('[data-picks-type-delta="noncreature_spells"]')).toHaveTextContent("+2");
    expect(summary.querySelector('[data-picks-type-delta="lands"]')).toBeNull();
    expect(within(summary).getByText("Average mana value: 4.0, 1.0 with preview")).toBeInTheDocument();
    expect(summary.querySelector("[data-picks-avg-mv]")).toHaveTextContent("4.0");
    expect(summary.querySelector("[data-picks-avg-mv-preview]")).toHaveTextContent("\u21921.0");
    expect(within(summary).getByRole("listitem", { name: "White: 1 (-1 preview)" })).toBeInTheDocument();
    expect(summary.querySelector('[data-picks-color-delta="white"]')).toHaveTextContent("-1");
    expect(within(summary).getByRole("listitem", { name: "Red: 0 (+2 preview)" })).toBeInTheDocument();
    expect(summary.querySelector('[data-picks-color-delta="red"]')).toHaveTextContent("+2");
    expect(summary.querySelector('[data-mana-curve-meter="1"]')).toHaveAttribute("aria-valuetext", "0 (+2 preview)");
    expect(summary.querySelector('[data-mana-curve-meter="4"]')).toHaveAttribute("aria-valuenow", "1");
    expect(summary.querySelector('[data-mana-curve-meter="4"]')).toHaveAttribute("aria-valuetext", "1 (-1 preview)");
    expect(summary.querySelector('[data-mana-curve-meter="4"]')).toHaveAttribute("data-mana-curve-preview-delta", "-1");
    expect(summary.querySelector('[data-mana-curve-meter="4"] [data-mana-curve-preview-bar]')).toHaveAttribute(
      "data-mana-curve-preview-direction",
      "decrease",
    );
    expect(engine.preview).toHaveBeenCalledWith({
      pool: [librarian],
      candidate_cards: [shock, bolt],
      activated_effect_ids: ["lib-1"],
    } satisfies DraftPickPreviewRequest);
  });

  it("opens a full DeckStatistics popover live while picking", async () => {
    const pool = [pick("a", "Alpha", ["U"]), pick("b", "Beta", ["W"])];
    engine.analyze.mockResolvedValue(
      answer(1, 1, [0, 1, 0, 1, 0, 0, 0], {
        mean_mana_value: 2.0,
        color_pips: [2, 1, 0, 0, 0],
        type_rows: [
          { core_type: "Creature", count: 1 },
          { core_type: "Instant", count: 1 },
        ],
      }),
    );

    render(<DraftPicksSummary pool={pool} colorCounts={{ ...NO_COLORS, white: 1, blue: 1 }} />);
    await screen.findAllByRole("meter");

    fireEvent.click(screen.getByRole("button", { name: "Stats" }));
    const dialog = screen.getByRole("dialog", { name: "Pick statistics" });
    expect(within(dialog).getByText("Average Mana Cost")).toBeInTheDocument();
    expect(within(dialog).getByText("2.00")).toBeInTheDocument();
    expect(within(dialog).getByText("Creature")).toBeInTheDocument();
    expect(within(dialog).getByText("Instant")).toBeInTheDocument();
    expect(within(dialog).getAllByRole("meter")).toHaveLength(7);
  });

  it("renders a tiny live curve with signed preview deltas via DraftPicksInlineCurve", async () => {
    const pool = [pick("a", "Alpha", ["U"])];
    const candidate = pick("cand", "Shock", ["R"]);
    engine.analyze.mockResolvedValue(answer(1, 0, [0, 0, 1, 0, 0, 0, 0]));
    engine.preview.mockResolvedValue({
      projected: answer(0, 1, [0, 1, 0, 0, 0, 0, 0]),
      impact: {
        curve_deltas: [0, 1, -1, 0, 0, 0, 0],
        section_deltas: [
          { kind: "creatures", delta: -1 },
          { kind: "noncreature_spells", delta: 1 },
          { kind: "lands", delta: 0 },
        ],
        color_deltas: { white: 0, blue: -1, black: 0, red: 1, green: 0 },
        mean_mana_value: 1.0,
        mean_mana_value_delta: -1.0,
      },
    } satisfies DraftPickPreviewAnalysis);

    const { container } = render(
      <DraftPicksInlineCurve pool={pool} candidateCards={[candidate]} activatedEffectIds={["a"]} />,
    );
    expect(await screen.findAllByRole("meter")).toHaveLength(7);
    expect(container.querySelector('[data-mana-curve-meter="1"] [data-mana-curve-preview-bar]')).toHaveAttribute(
      "data-mana-curve-preview-direction",
      "increase",
    );
    expect(container.querySelector('[data-mana-curve-meter="2"] [data-mana-curve-preview-bar]')).toHaveAttribute(
      "data-mana-curve-preview-direction",
      "decrease",
    );
  });

  it("withholds color, type, curve and avg MV preview deltas while preview analysis is pending or unresolved", async () => {
    const pool = [pick("a", "Alpha", ["U"])];
    const candidate = pick("cand", "Serra Angel", ["W"]);
    const baseAnswer = answer(1, 0, [0, 0, 1, 0, 0, 0, 0], {
      mean_mana_value: 2.0,
      color_counts: { ...NO_COLORS, blue: 1 },
    });
    engine.analyze.mockResolvedValue(baseAnswer);
    let resolvePreview!: (next: DraftPickPreviewAnalysis) => void;
    engine.preview.mockImplementation(
      () => new Promise<DraftPickPreviewAnalysis>((settle) => { resolvePreview = settle; }),
    );

    render(
      <DraftPicksSummary
        pool={pool}
        colorCounts={{ ...NO_COLORS, blue: 1 }}
        candidateCards={[candidate]}
      />,
    );

    const summary = await screen.findByRole("region", { name: "Your picks" });
    await within(summary).findAllByRole("meter");
    // Preview is still pending: no engine-unsynchronized color delta or curve preview may appear.
    expect(summary.querySelector('[data-picks-color-delta="white"]')).toBeNull();
    expect(within(summary).getByRole("listitem", { name: "White: 0" })).toBeInTheDocument();
    expect(summary.querySelector("[data-mana-curve-preview-bar]")).toBeNull();

    // Unresolved or invalid-effect preview response also withholds every delta.
    await act(async () => resolvePreview({ projected: null, impact: null }));
    expect(summary.querySelector('[data-picks-color-delta="white"]')).toBeNull();
    expect(summary.querySelector("[data-mana-curve-preview-bar]")).toBeNull();
  });

  it("preserves a completed multi-card selection when hovering or focusing either selected card", () => {
    const signet = pick("p1", "Arcane Signet", []);
    const tower = pick("p2", "Command Tower", []);
    const serra = pick("p3", "Serra Angel", ["W"]);
    const pack = [signet, tower, serra];

    // Hovering or focusing either card inside the selected set preserves both cards.
    expect(resolveCandidatePackCards(pack, "p1", "p1", ["p2"])).toEqual([signet, tower]);
    expect(resolveCandidatePackCards(pack, "p2", "p1", ["p2"])).toEqual([signet, tower]);
    // Hovering an unselected third card previews that single candidate for comparison.
    expect(resolveCandidatePackCards(pack, "p3", "p1", ["p2"])).toEqual([serra]);
    // Clearing hover keeps the full selected set.
    expect(resolveCandidatePackCards(pack, null, "p1", ["p2"])).toEqual([signet, tower]);
    expect(resolveCandidatePackCards(pack, "missing", "p1")).toEqual([signet]);
    expect(resolveCandidatePackCards(pack, "missing", "gone")).toEqual([]);
    expect(resolveCandidatePackCards(null, "p1", "p2")).toEqual([]);
  });
});
