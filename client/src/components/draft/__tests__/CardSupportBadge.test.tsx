import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CardSupportBadge } from "../CardSupportBadge";
import { CardInspector } from "../workspace/CardInspector";

vi.mock("../../../services/cardSupport", () => ({
  lookupCardSupport: (name: string) => Promise.resolve(
    name === "Shock"
      ? { status: "supported" }
      : name === "Nonesuch"
      ? { status: "unknown" }
      : {
        status: "unsupported",
        card: {
          name,
          gaps: ["Trigger:x"],
          gap_details: [{ handler: "Trigger:x", source_text: "Whenever it attacks, scheme." }],
        },
      },
  ),
}));

vi.mock("../../../hooks/useEngineCardData", () => ({ useEngineCardData: () => null }));

vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: "/card.png", isLoading: false }),
}));

afterEach(cleanup);

describe("draft card support flags", () => {
  it("badges an unsupported card with the engine's gap details", async () => {
    render(<CardSupportBadge cardName="Schemer" />);
    const badge = await screen.findByRole("img", { name: /Whenever it attacks, scheme\. \[Trigger:x\]/ });
    expect(badge).toHaveAttribute("title", badge.getAttribute("aria-label"));
  });

  it("badges a card the engine does not know, and no supported card", async () => {
    const { container } = render(<>
      <CardSupportBadge cardName="Shock" />
      <CardSupportBadge cardName="Nonesuch" />
    </>);
    await screen.findByRole("img", { name: "The engine has no rules data for this card." });
    expect(container.querySelectorAll("[data-card-support]")).toHaveLength(1);
  });

  it("lists the gaps in the card inspector", async () => {
    render(<CardInspector card={{ name: "Schemer" }} emptyLabel="" />);
    expect(await screen.findByTestId("unsupported-gap-list"))
      .toHaveTextContent("Whenever it attacks, scheme.");
  });
});
