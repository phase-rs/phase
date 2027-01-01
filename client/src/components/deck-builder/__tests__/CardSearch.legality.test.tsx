import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useState } from "react";

import type { GameFormat, ManaColor } from "../../../adapter/types";
import type { ScryfallCard } from "../../../services/scryfall";
import { CardSearch, type CardSearchFilters } from "../CardSearch";

const searchCardsMock = vi.fn(
  async (_query: unknown): Promise<{ cards: ScryfallCard[]; total: number }> => ({ cards: [], total: 0 }),
);

vi.mock("../../../hooks/useSetList", () => ({
  useSetList: () => null,
}));

vi.mock("../../../services/engineRuntime", () => ({
  searchCards: (query: unknown) => searchCardsMock(query),
}));

interface HarnessProps {
  initialFilters: CardSearchFilters;
  deckFormat: GameFormat;
  legalColorIdentity?: ManaColor[];
  legalColorIdentityWildcards?: number;
}

function Harness({ initialFilters, deckFormat, legalColorIdentity, legalColorIdentityWildcards }: HarnessProps) {
  const [filters, setFilters] = useState(initialFilters);
  return (
    <CardSearch
      onResults={vi.fn()}
      filters={filters}
      onFiltersChange={setFilters}
      onReset={() => setFilters({ ...initialFilters, browseFormat: deckFormat })}
      deckFormat={deckFormat}
      legalColorIdentity={legalColorIdentity}
      legalColorIdentityWildcards={legalColorIdentityWildcards}
    />
  );
}

beforeEach(() => {
  vi.useFakeTimers();
  searchCardsMock.mockClear();
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
});

async function flushSearch() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(350);
  });
}

describe("CardSearch deck-legality defaults and toggle", () => {
  it("passes format legality and commander color identity when searching in legal mode", async () => {
    render(
      <Harness
        initialFilters={{
          text: "bolt",
          colors: [],
          type: "",
          sets: [],
          browseFormat: "Commander",
        }}
        deckFormat="Commander"
        legalColorIdentity={["White", "Blue"]}
      />,
    );

    await flushSearch();

    expect(searchCardsMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        text: "bolt",
        legalFormat: "commander",
        colorIdentityWithin: ["White", "Blue"],
      }),
    );
  });

  it("preserves an empty color identity for a colorless commander", async () => {
    render(
      <Harness
        initialFilters={{
          text: "ring",
          colors: [],
          type: "",
          sets: [],
          browseFormat: "Commander",
        }}
        deckFormat="Commander"
        legalColorIdentity={[]}
      />,
    );

    await flushSearch();

    expect(searchCardsMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        text: "ring",
        legalFormat: "commander",
        colorIdentityWithin: [],
      }),
    );
  });

  it("sends the engine's pre-game wildcards alongside the fixed identity", async () => {
    // CR 903.4b: Piper alone reports a colorless fixed identity with one open
    // choice, so Legal admits mono-color cards but not two-color ones.
    render(
      <Harness
        initialFilters={{
          text: "bears",
          colors: [],
          type: "",
          sets: [],
          browseFormat: "Commander",
        }}
        deckFormat="Commander"
        legalColorIdentity={[]}
        legalColorIdentityWildcards={1}
      />,
    );

    await flushSearch();

    expect(searchCardsMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        text: "bears",
        legalFormat: "commander",
        colorIdentityWithin: [],
        colorIdentityWildcards: 1,
      }),
    );
  });

  it("drops both format legality and color identity when toggled to All cards and restores them on Legal", async () => {
    render(
      <Harness
        initialFilters={{
          text: "bolt",
          colors: [],
          type: "",
          sets: [],
          browseFormat: "Commander",
        }}
        deckFormat="Commander"
        legalColorIdentity={["Green"]}
      />,
    );

    await flushSearch();

    const allButton = screen.getByRole("button", { name: "All cards" });
    const legalButton = screen.getByRole("button", { name: "Legal" });
    expect(legalButton).toHaveAttribute("aria-pressed", "true");
    expect(allButton).toHaveAttribute("aria-pressed", "false");

    await act(async () => {
      allButton.click();
    });
    await flushSearch();

    expect(allButton).toHaveAttribute("aria-pressed", "true");
    expect(legalButton).toHaveAttribute("aria-pressed", "false");
    expect(searchCardsMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        text: "bolt",
        legalFormat: undefined,
        colorIdentityWithin: undefined,
      }),
    );

    await act(async () => {
      legalButton.click();
    });
    await flushSearch();

    expect(searchCardsMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        text: "bolt",
        legalFormat: "commander",
        colorIdentityWithin: ["Green"],
      }),
    );
  });

  it("does not apply commander color identity or mark Legal active when browsing a different format than the deck format", async () => {
    render(
      <Harness
        initialFilters={{
          text: "bolt",
          colors: [],
          type: "",
          sets: [],
          browseFormat: "Modern",
        }}
        deckFormat="Commander"
        legalColorIdentity={["Green"]}
      />,
    );

    await flushSearch();

    expect(screen.getByRole("group", { name: "Format Legality" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Legal" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "All cards" })).toHaveAttribute("aria-pressed", "false");
    expect(searchCardsMock).toHaveBeenLastCalledWith(
      expect.objectContaining({
        text: "bolt",
        legalFormat: "modern",
        colorIdentityWithin: undefined,
      }),
    );
  });

  it("Legal calls onLegalize to clear the pinned browse format instead of pinning it", async () => {
    const onLegalize = vi.fn();
    render(
      <CardSearch
        onResults={vi.fn()}
        filters={{ text: "bolt", colors: [], type: "", sets: [], browseFormat: "all" }}
        onFiltersChange={vi.fn()}
        onReset={vi.fn()}
        onLegalize={onLegalize}
        deckFormat="Commander"
        legalColorIdentity={["Green"]}
      />,
    );

    await act(async () => {
      screen.getByRole("button", { name: "Legal" }).click();
    });

    expect(onLegalize).toHaveBeenCalledTimes(1);
  });

  it("withholds Legal results while commander identity is pending instead of searching unrestricted", async () => {
    const onResults = vi.fn();
    render(
      <CardSearch
        onResults={onResults}
        filters={{ text: "bolt", colors: [], type: "", sets: [], browseFormat: "Commander" }}
        onFiltersChange={vi.fn()}
        onReset={vi.fn()}
        deckFormat="Commander"
        legalColorIdentity={undefined}
        legalColorIdentityPending
      />,
    );

    await flushSearch();

    expect(searchCardsMock).not.toHaveBeenCalled();
    expect(onResults).toHaveBeenLastCalledWith([], 0, "Commander|Commander|||pending");
  });

  it("withholds Legal results and reports an error when the commander check failed", async () => {
    const onResults = vi.fn();
    render(
      <CardSearch
        onResults={onResults}
        filters={{ text: "bolt", colors: [], type: "", sets: [], browseFormat: "Commander" }}
        onFiltersChange={vi.fn()}
        onReset={vi.fn()}
        deckFormat="Commander"
        legalColorIdentity={undefined}
        legalColorIdentityFailed
      />,
    );

    await flushSearch();

    expect(searchCardsMock).not.toHaveBeenCalled();
    expect(onResults).toHaveBeenLastCalledWith([], 0, "Commander|Commander|||failed");
    expect(screen.getByText("Search failed")).toBeInTheDocument();
  });

  it("drops the previous scope's results immediately when Legal scope changes", async () => {
    const onResults = vi.fn();
    const staleCard = { name: "Lightning Bolt" } as unknown as ScryfallCard;
    searchCardsMock.mockResolvedValueOnce({ cards: [staleCard], total: 1 });
    const baseFilters: CardSearchFilters = { text: "x", colors: [], type: "", sets: [], browseFormat: "all" };
    const { rerender } = render(
      <CardSearch
        onResults={onResults}
        filters={{ ...baseFilters }}
        onFiltersChange={vi.fn()}
        onReset={vi.fn()}
        deckFormat="Commander"
        legalColorIdentity={["Red"]}
      />,
    );

    await flushSearch();
    expect(onResults).toHaveBeenLastCalledWith([staleCard], 1, "all|Commander|||ready");
    expect(searchCardsMock).toHaveBeenLastCalledWith(
      expect.objectContaining({ colorIdentityWithin: undefined }),
    );

    // Switching All cards -> Legal changes scope: the All-scope red result
    // must clear at once, before the debounced Legal search resolves. The
    // cleared results keep the previous (All) scope's stamp, so the stored
    // stamp disagrees with the live key until the fresh batch lands.
    rerender(
      <CardSearch
        onResults={onResults}
        filters={{ ...baseFilters, browseFormat: "Commander" }}
        onFiltersChange={vi.fn()}
        onReset={vi.fn()}
        deckFormat="Commander"
        legalColorIdentity={["Red"]}
      />,
    );
    expect(onResults).toHaveBeenLastCalledWith([], 0, "all|Commander|||ready");

    await flushSearch();
    expect(searchCardsMock).toHaveBeenLastCalledWith(
      expect.objectContaining({ colorIdentityWithin: ["Red"] }),
    );
  });

  it("hides the Legal / All cards toggle when the deck format has neither a legality table nor commander identity", () => {
    render(
      <Harness
        initialFilters={{
          text: "",
          colors: [],
          type: "",
          sets: [],
          browseFormat: "Freeform",
        }}
        deckFormat="Freeform"
      />,
    );

    expect(screen.queryByRole("group", { name: "Format Legality" })).not.toBeInTheDocument();
  });
});
