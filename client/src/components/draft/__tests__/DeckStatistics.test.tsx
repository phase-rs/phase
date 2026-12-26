import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { DeckStatistics } from "../DeckStatistics";

describe("DeckStatistics", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders mana pips alongside land mana sources for each WUBRG color", () => {
    render(
      <DeckStatistics
        analysis={{
          total: 40,
          statistics: {
            lands: 17,
            spells: 23,
            basic_lands: 15,
            curve: [0, 3, 7, 6, 4, 2, 1],
            mean_mana_value: 2.87,
            type_rows: [
              { core_type: "Land", count: 17 },
              { core_type: "Creature", count: 16 },
              { core_type: "Instant", count: 7 },
            ],
            color_pips: [14, 0, 11, 0, 2],
            color_sources: [9, 0, 8, 0, 2],
          },
        }}
        unavailableLabel="Unavailable"
      />,
    );

    const [manaTable] = screen.getAllByRole("table");
    const headers = within(manaTable).getAllByRole("columnheader").map((th) => th.textContent);
    expect(headers).toEqual(["Mana Color", "Count in Cost", "Sources"]);
    // CR 106.7: Reflecting Pool's colors come from the player's other lands, so
    // the engine's count leaves them out and the column says so in plain sight.
    const note = screen.getByText(/Not counted: mana from triggered abilities \(Crumbling Vestige\), and colors a card leaves to other cards, a commander or the game \(Reflecting Pool/);
    expect(note).toBeVisible();
    expect(within(manaTable).getByRole("columnheader", { name: "Sources" }))
      .toHaveAccessibleDescription(note.textContent!);

    const rows = within(manaTable).getAllByRole("row").slice(1);
    const values = rows.map((row) => [
      within(row).getByRole("rowheader").textContent?.trim(),
      ...within(row).getAllByRole("cell").map((cell) => cell.textContent),
    ]);
    expect(values).toEqual([
      ["W", "14", "9"],
      ["U", "0", "0"],
      ["B", "11", "8"],
      ["R", "0", "0"],
      ["G", "2", "2"],
    ]);
  });

  it("withholds both tables while statistics are unavailable", () => {
    render(<DeckStatistics analysis={null} unavailableLabel="Reading deck statistics..." />);

    expect(screen.queryByRole("table")).toBeNull();
    expect(document.querySelector("[data-deck-statistics-unavailable]")).toHaveTextContent("Reading deck statistics...");
  });
});
