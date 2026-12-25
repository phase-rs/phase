import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DraftPlayerView } from "../../../adapter/draft-adapter";
import type { DraftPickScore, DraftScoreCard } from "../../../services/draftPickScore";
import { useSitePrefsStore } from "../../../stores/sitePrefsStore";
import { DraftPickGuide } from "../DraftPickGuide";

const view = {
  current_pack: [
    { instance_id: "a", name: "Rare Dragon", rarity: "rare", colors: ["R"], cmc: 2, type_line: "Creature — Dragon" },
    { instance_id: "b", name: "Common Bear", rarity: "common", colors: ["R"], cmc: 2, type_line: "Creature — Bear" },
  ],
  pool: [{ name: "Mountain", rarity: "common", colors: ["R"], cmc: 0, type_line: "Basic Land — Mountain" }],
} as unknown as Pick<DraftPlayerView, "current_pack" | "pool">;

function fakeScorer(): ReturnType<typeof vi.fn<(card: DraftScoreCard, pool: readonly DraftScoreCard[]) => DraftPickScore>> {
  return vi.fn((card: DraftScoreCard) => ({
    instanceId: card.name,
    name: card.name,
    score: card.rarity === "rare" ? 8.5 : 5.2,
    grade: card.rarity === "rare" ? ("A" as const) : ("C" as const),
    reason: card.rarity === "rare" ? "Rare power" : "Fills a 2-drop",
  }));
}

beforeEach(() => {
  localStorage.clear();
  useSitePrefsStore.setState({ draftPickHints: true });
});
afterEach(cleanup);

describe("DraftPickGuide", () => {
  it("shows the top pick suggestion and a backup by default", () => {
    const scorer = fakeScorer();
    render(<DraftPickGuide view={view} scorer={scorer} />);
    const panel = screen.getByTestId("draft-pick-guide");
    expect(panel.textContent).toContain("Suggested pick");
    expect(panel.textContent).toContain("Rare Dragon");
    expect(panel.textContent).not.toContain("/10");
    expect(panel.textContent).toContain("Rare power");
    expect(panel.textContent).toContain("Common Bear");
    expect(scorer).toHaveBeenCalledTimes(2);
    // Suggestions are advice, not pick buttons.
    expect(panel.querySelectorAll("button")).toHaveLength(0);
  });

  it("renders nothing and does not score when the player disabled hints", () => {
    useSitePrefsStore.setState({ draftPickHints: false });
    const scorer = fakeScorer();
    const { container } = render(<DraftPickGuide view={view} scorer={scorer} />);
    expect(container.textContent).toBe("");
    expect(scorer).not.toHaveBeenCalled();
  });

  it("is always disabled in ranked drafts even when the preference is on", () => {
    useSitePrefsStore.setState({ draftPickHints: true });
    const scorer = fakeScorer();
    const { container } = render(<DraftPickGuide view={view} ranked scorer={scorer} />);
    expect(container.querySelector('[data-testid="draft-pick-guide"]')).toBeNull();
    expect(scorer).not.toHaveBeenCalled();
  });

  it("renders nothing when there is no active pack", () => {
    const scorer = fakeScorer();
    const { container } = render(<DraftPickGuide view={{ current_pack: [], pool: [] } as unknown as typeof view} scorer={scorer} />);
    expect(container.textContent).toBe("");
    expect(scorer).not.toHaveBeenCalled();
  });

  it("forceDisabled also hides", () => {
    const scorer = fakeScorer();
    const { container } = render(<DraftPickGuide view={view} forceDisabled scorer={scorer} />);
    expect(container.textContent).toBe("");
    expect(scorer).not.toHaveBeenCalled();
  });
});
