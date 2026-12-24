import { act, useState } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CardNameAutocomplete } from "../debugFields";

// Byte-sorted, as card-names.json is. Thirteen names that merely contain
// "terror" sort ahead of "Terror" itself — more than the twelve suggestions
// shown at once.
const { CONTAINS_TERROR_BEFORE_EXACT, NAMES_LOADED } = vi.hoisted(() => {
  const containsTerror = [
    "Balance of Terror",
    "Deathleaper, Terror Weapon",
    "Deep-Sea Terror",
    "Goreclaw, Terror of Qal Sisma",
    "Lorthos, Tentacled Terror",
    "Night Terrors",
    "Pactdoll Terror",
    "Reign of Terror",
    "Replicating Terror",
    "Runed Terror",
    "Sheoldred's Terror",
    "Sky Terror",
    "Stingerback Terror",
  ];
  return {
    CONTAINS_TERROR_BEFORE_EXACT: containsTerror,
    NAMES_LOADED: Promise.resolve([...containsTerror, "Terror", "Terror Ballista"]),
  };
});

vi.mock("../../../services/cardNames", () => ({
  getCardNames: () => NAMES_LOADED,
}));

function Harness() {
  const [value, setValue] = useState("");
  return <CardNameAutocomplete value={value} onChange={setValue} />;
}

async function renderWithNamesLoaded() {
  render(<Harness />);
  await act(async () => {
    await NAMES_LOADED;
  });
}

const suggestions = () => screen.queryAllByRole("button").map((button) => button.textContent);

afterEach(() => {
  cleanup();
});

describe("CardNameAutocomplete", () => {
  it("offers no suggestions once the name is typed exactly", async () => {
    expect(CONTAINS_TERROR_BEFORE_EXACT.length).toBeGreaterThan(12);
    await renderWithNamesLoaded();

    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Terror" } });

    expect(suggestions()).toEqual([]);
  });

  it("suggests the exact name, ahead of names that only contain the query, one character short of it", async () => {
    await renderWithNamesLoaded();

    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Terro" } });

    expect(suggestions()).toEqual([
      "Terror",
      "Terror Ballista",
      ...CONTAINS_TERROR_BEFORE_EXACT.slice(0, 10),
    ]);
  });
});
