import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CardInspector } from "../workspace/CardInspector";

const faces = vi.hoisted(() => new Map<string, unknown>());

vi.mock("../../../hooks/useEngineCardData", () => ({
  useEngineCardData: (name: string | null) => (name === null ? null : faces.get(name) ?? null),
}));

vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: "/card.png", isLoading: false }),
}));

afterEach(() => {
  cleanup();
  faces.clear();
});

describe("CardInspector", () => {
  it("asks for a card while nothing is inspected", () => {
    render(<CardInspector card={null} emptyLabel="Hover or focus a card to inspect it." />);
    expect(screen.getByText("Hover or focus a card to inspect it.")).toBeInTheDocument();
    expect(screen.queryByRole("img")).toBeNull();
  });

  it("shows the card large with the engine's name, type line and rules text", () => {
    faces.set("Llanowar Elves", {
      name: "Llanowar Elves",
      card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Druid"] },
      oracle_text: "{T}: Add {G}.",
    });
    const { container } = render(<CardInspector
      card={{ name: "Llanowar Elves", sourcePrinting: { setCode: "DOM", collectorNumber: "168" } }}
      emptyLabel="Hover or focus a card to inspect it."
    />);
    expect(screen.getByRole("img", { name: "Llanowar Elves" })).toHaveAttribute("src", "/card.png");
    expect(screen.getByRole("heading", { name: "Llanowar Elves" })).toBeInTheDocument();
    expect(container.querySelector("[data-card-inspector-type]")).toHaveTextContent("Creature — Elf Druid");
    // Rules text renders its mana symbols as symbols.
    const figure = container.querySelector("[data-card-inspector]")!;
    expect(figure).toHaveTextContent(/: Add/);
    expect(figure.textContent).not.toContain("{T}");
    expect(figure.textContent).not.toContain("{G}");
  });

  it("prefers the engine's localized type line", () => {
    faces.set("Shock", {
      name: "Shock",
      card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
      localized_type_line: "Spontanzauber",
      oracle_text: "",
    });
    const { container } = render(<CardInspector card={{ name: "Shock" }} emptyLabel="" />);
    expect(container.querySelector("[data-card-inspector-type]")).toHaveTextContent("Spontanzauber");
  });
});
