import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import type { GameFormat } from "../../adapter/types";
import type { CardSearchFilters } from "../../components/deck-builder/CardSearch";
import { DeckBuilderPage } from "../DeckBuilderPage";

let capturedProps:
  | {
      format: GameFormat;
      searchFilters: CardSearchFilters;
      onFormatChange: (format: GameFormat) => void;
      onSearchFiltersChange: (filters: CardSearchFilters) => void;
      onBrowseFormatChange: (filters: CardSearchFilters) => void;
      onResetSearch: () => void;
      onLegalize?: () => void;
    }
  | undefined;

vi.mock("../../audio/useAudioContext", () => ({
  useAudioContext: () => undefined,
}));

vi.mock("../../hooks/useAltToggle", () => ({
  useAltToggle: () => undefined,
}));

vi.mock("../../components/card/CardPreview", () => ({
  CardPreview: () => null,
}));

vi.mock("../../components/deck-builder/DeckBuilder", () => ({
  DeckBuilder: (props: {
    format: GameFormat;
    searchFilters: CardSearchFilters;
    onFormatChange: (format: GameFormat) => void;
    onSearchFiltersChange: (filters: CardSearchFilters) => void;
    onBrowseFormatChange: (filters: CardSearchFilters) => void;
    onResetSearch: () => void;
    onLegalize?: () => void;
  }) => {
    capturedProps = {
      format: props.format,
      searchFilters: props.searchFilters,
      onFormatChange: props.onFormatChange,
      onSearchFiltersChange: props.onSearchFiltersChange,
      onBrowseFormatChange: props.onBrowseFormatChange,
      onResetSearch: props.onResetSearch,
      onLegalize: props.onLegalize,
    };
    return <div>Deck Builder</div>;
  },
}));

function renderDeckBuilderPage(initialEntry: string) {
  return render(
    <MemoryRouter initialEntries={[initialEntry]}>
      <Routes>
        <Route path="/deck-builder" element={<DeckBuilderPage />} />
      </Routes>
    </MemoryRouter>,
  );
}

beforeEach(() => {
  capturedProps = undefined;
});

afterEach(cleanup);

describe("DeckBuilderPage format routing", () => {
  it("falls back when the URL deck format is Two-Headed Giant", () => {
    renderDeckBuilderPage("/deck-builder?format=twoheadedgiant");

    expect(capturedProps?.format).toBe("Standard");
  });

  it("accepts Planechase as a deck-builder format", () => {
    renderDeckBuilderPage("/deck-builder?format=planechase");

    expect(capturedProps?.format).toBe("Planechase");
  });

  it("accepts Planechase Commander as a deck-builder format", () => {
    renderDeckBuilderPage("/deck-builder?format=planechasecommander");

    expect(capturedProps?.format).toBe("PlanechaseCommander");
  });

  it("falls back when the URL browse legality filter is Two-Headed Giant", () => {
    renderDeckBuilderPage("/deck-builder?browseFormat=twoheadedgiant");

    expect(capturedProps?.searchFilters.browseFormat).toBe("Standard");
  });

  it("accepts Planechase as a browse legality filter", () => {
    renderDeckBuilderPage("/deck-builder?browseFormat=planechase");

    expect(capturedProps?.searchFilters.browseFormat).toBe("Planechase");
  });

  it("accepts Planechase Commander as a browse legality filter", () => {
    renderDeckBuilderPage("/deck-builder?browseFormat=planechasecommander");

    expect(capturedProps?.searchFilters.browseFormat).toBe("PlanechaseCommander");
  });

  it("defaults browseFormat to the active deck format when omitted", () => {
    renderDeckBuilderPage("/deck-builder");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Standard");

    cleanup();
    renderDeckBuilderPage("/deck-builder?format=commander");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Commander");
  });

  it("preserves explicit browseFormat=all across format changes and resets to deck format", () => {
    renderDeckBuilderPage("/deck-builder?format=commander");

    act(() => {
      capturedProps?.onFormatChange("Modern");
    });
    expect(capturedProps?.format).toBe("Modern");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Modern");

    act(() => {
      capturedProps?.onSearchFiltersChange({
        ...capturedProps.searchFilters,
        browseFormat: "all",
      });
    });
    expect(capturedProps?.searchFilters.browseFormat).toBe("all");

    act(() => {
      capturedProps?.onFormatChange("Commander");
    });
    expect(capturedProps?.format).toBe("Commander");
    expect(capturedProps?.searchFilters.browseFormat).toBe("all");

    act(() => {
      capturedProps?.onResetSearch();
    });
    expect(capturedProps?.searchFilters.browseFormat).toBe("Commander");
  });

  it("Legal clears the pinned browse format so later deck-format changes are followed", () => {
    renderDeckBuilderPage("/deck-builder?format=commander");

    act(() => {
      capturedProps?.onBrowseFormatChange({
        ...capturedProps.searchFilters,
        browseFormat: "all",
      });
    });
    expect(capturedProps?.searchFilters.browseFormat).toBe("all");

    act(() => {
      capturedProps?.onLegalize?.();
    });
    expect(capturedProps?.searchFilters.browseFormat).toBe("Commander");

    act(() => {
      capturedProps?.onFormatChange("Modern");
    });
    expect(capturedProps?.format).toBe("Modern");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Modern");
  });

  it("preserves an explicit same-format pin across a later deck-format switch", () => {
    // F3: selecting Commander while already editing Commander pins it — the
    // pin must survive a later switch to Modern instead of following.
    renderDeckBuilderPage("/deck-builder?format=commander");

    act(() => {
      capturedProps?.onBrowseFormatChange({
        ...capturedProps.searchFilters,
        browseFormat: "Commander",
      });
    });
    expect(capturedProps?.searchFilters.browseFormat).toBe("Commander");

    act(() => {
      capturedProps?.onFormatChange("Modern");
    });
    expect(capturedProps?.format).toBe("Modern");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Commander");
  });

  it("does not pin the browse format on plain text edits while following", () => {
    // F4: typing while following the deck must not freeze the browse format —
    // a later deck-format switch still follows the new deck.
    renderDeckBuilderPage("/deck-builder?format=commander");

    act(() => {
      capturedProps?.onSearchFiltersChange({
        ...capturedProps.searchFilters,
        text: "bolt",
      });
    });
    expect(capturedProps?.searchFilters.browseFormat).toBe("Commander");

    act(() => {
      capturedProps?.onFormatChange("Modern");
    });
    expect(capturedProps?.format).toBe("Modern");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Modern");
  });

  it("treats an invalid browseFormat as fallback state instead of a pin", () => {
    // F3: a bogus query falls back to the deck format for display, and a later
    // deck-format switch follows the new deck instead of promoting the fallback.
    renderDeckBuilderPage("/deck-builder?format=commander&browseFormat=bogus");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Commander");

    act(() => {
      capturedProps?.onFormatChange("Modern");
    });
    expect(capturedProps?.format).toBe("Modern");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Modern");
  });

  it("handles uppercase browseFormat=ALL, falls back invalid values to deckFormat, and keeps explicit pins", () => {
    renderDeckBuilderPage("/deck-builder?browseFormat=ALL");
    expect(capturedProps?.searchFilters.browseFormat).toBe("all");

    cleanup();
    renderDeckBuilderPage("/deck-builder?format=commander&browseFormat=twoheadedgiant");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Commander");

    cleanup();
    renderDeckBuilderPage("/deck-builder?format=commander&browseFormat=standard");
    expect(capturedProps?.searchFilters.browseFormat).toBe("Standard");

    act(() => {
      capturedProps?.onFormatChange("Standard");
    });
    expect(capturedProps?.searchFilters.browseFormat).toBe("Standard");

    act(() => {
      capturedProps?.onFormatChange("Modern");
    });
    expect(capturedProps?.searchFilters.browseFormat).toBe("Standard");
  });
});
