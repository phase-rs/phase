import { beforeEach, describe, expect, it, vi } from "vitest";

import { lookupCardSupport } from "../cardSupport";

const evaluate = vi.hoisted(() => vi.fn());

vi.mock("../deckCompatibility", () => ({ evaluateDeckCompatibility: evaluate }));

const gapped = { name: "Fire", entry_names: ["Fire // Ice"], gaps: ["Effect:x"] };

beforeEach(() => {
  evaluate.mockReset();
});

describe("lookupCardSupport", () => {
  it("answers a whole tick's names from one engine call and caches them", async () => {
    evaluate.mockResolvedValue({
      unknown_cards: ["Nonesuch"],
      coverage: { unsupported_cards: [gapped] },
    });

    const answers = await Promise.all(
      ["Fire // Ice", "Nonesuch", "Shock", "Shock"].map(lookupCardSupport),
    );

    expect(answers).toEqual([
      { status: "unsupported", card: gapped },
      { status: "unknown" },
      { status: "supported" },
      { status: "supported" },
    ]);
    await lookupCardSupport("Shock");
    expect(evaluate).toHaveBeenCalledTimes(1);
    expect(evaluate.mock.calls[0][0].main).toEqual([
      { name: "Fire // Ice", count: 1 },
      { name: "Nonesuch", count: 1 },
      { name: "Shock", count: 1 },
    ]);
  });

  it("does not cache a failed call", async () => {
    evaluate.mockRejectedValueOnce(new Error("no card database"));
    evaluate.mockResolvedValue({ unknown_cards: [], coverage: { unsupported_cards: [] } });

    await expect(lookupCardSupport("Opt")).rejects.toThrow("no card database");
    await expect(lookupCardSupport("Opt")).resolves.toEqual({ status: "supported" });
  });
});
