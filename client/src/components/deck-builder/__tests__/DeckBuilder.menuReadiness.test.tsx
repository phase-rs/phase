// A list-view context menu opened before scryfall-data is resident must update
// once it arrives. Kept in its own file: the data cache is module-level, so this
// needs a module graph in which nothing has loaded it yet.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { STORAGE_KEY_PREFIX } from "../../../constants/storage";
import { printingsFixtureFetch } from "../../../services/__tests__/printingsFixture";
import {
  WITNESS_DATA,
  WITNESS_ORACLE,
  WITNESS_ROWS,
} from "../../../services/__tests__/realPrintingsFixtures";
import { DeckBuilder } from "../DeckBuilder";

vi.mock("react-router", () => ({
  useNavigate: () => vi.fn(),
}));
vi.mock("../../../hooks/useIsMobile", () => ({
  useIsMobile: () => false,
}));
vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));
// The builder's card-data cache also fills from scryfall-data, and that render
// would refresh the menu by chance. Hold it still so only the menu's own
// readiness subscription can.
const { cardData } = vi.hoisted(() => ({
  cardData: { cardDataCache: new Map(), cacheCards: () => {} },
}));
vi.mock("../../../hooks/useDeckCardData", () => ({
  useDeckCardData: () => cardData,
}));
vi.mock("../CardSearch", () => ({
  CardSearch: () => <div>Card Search</div>,
}));

describe("DeckBuilder list context menu before scryfall-data is resident", () => {
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
    localStorage.clear();
  });

  it("offers Choose Art in the open menu once the data arrives", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    const shards = printingsFixtureFetch({ [WITNESS_ORACLE]: WITNESS_ROWS }, () => new Response(null, { status: 404 }));
    const fetchMock = vi.fn(async (input: string | URL | Request) => {
      if (String(input) !== "/scryfall-data.json") return shards(input);
      await gate;
      return Response.json({ "eternal witness": WITNESS_DATA, [WITNESS_ORACLE]: WITNESS_DATA });
    });
    vi.stubGlobal("fetch", fetchMock);
    const title = "Early menu";
    localStorage.setItem(STORAGE_KEY_PREFIX + title, JSON.stringify({
      main: [{ name: "Eternal Witness", count: 1 }],
      sideboard: [],
      format: "Commander",
    }));
    render(<DeckBuilder
      format="Commander"
      onFormatChange={vi.fn()}
      initialDeckName={title}
      searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
      onSearchFiltersChange={vi.fn()}
      onResetSearch={vi.fn()}
    />);
    const selector = '[data-card-name="eternal witness"] > div';
    await waitFor(() => expect(document.querySelector(selector)).not.toBeNull());
    fireEvent.contextMenu(document.querySelector(selector)!);
    const menu = await screen.findByRole("menu", { name: "Eternal Witness" });
    // Reach: the menu is open while the data request is still pending.
    expect(fetchMock.mock.calls.map(([url]) => String(url))).toContain("/scryfall-data.json");
    expect(within(menu).queryByRole("menuitem", { name: "Choose Art…" })).toBeNull();

    // Let the builder's own mount-time effects (the debounced deck evaluation
    // among them) finish, so none of their renders can refresh the menu for it.
    await act(() => new Promise<void>((resolve) => setTimeout(resolve, 600)));

    await act(async () => { release(); });
    await within(menu).findByRole("menuitem", { name: "Choose Art…" });
    expect(within(menu).queryByText("No alternate printings")).toBeNull();
  });
});
