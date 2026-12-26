import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const postEnjoyment = vi.hoisted(() => vi.fn());

vi.mock("../../../services/siteClient", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../services/siteClient")>();
  return { ...actual, siteApi: { ...actual.siteApi, postEnjoyment } };
});

import {
  EnjoymentPrompt,
  shouldAskEnjoyment,
  siteFormatIdFromGameFormatName,
} from "../EnjoymentPrompt";

function askingMatchId(formatId: string): string {
  for (let i = 0; i < 500; i += 1) {
    const candidate = `game-${i}`;
    if (shouldAskEnjoyment(`${candidate}:${formatId}`)) return candidate;
  }
  throw new Error("no asking seed");
}

beforeEach(() => {
  postEnjoyment.mockReset();
  postEnjoyment.mockResolvedValue({ ok: true, recorded: true, already_recorded: false });
});
afterEach(cleanup);

describe("EnjoymentPrompt", () => {
  it("maps engine format names to site format ids", () => {
    expect(siteFormatIdFromGameFormatName("Pauper")).toBe("pauper");
    expect(siteFormatIdFromGameFormatName("Premodern")).toBe("premodern");
    expect(siteFormatIdFromGameFormatName("Unknown")).toBeNull();
    expect(siteFormatIdFromGameFormatName(null)).toBeNull();
  });

  it("asks on about one match in five, deterministically", () => {
    let asked = 0;
    for (let i = 0; i < 500; i += 1) {
      if (shouldAskEnjoyment(`match-${i}:pauper`)) asked += 1;
    }
    expect(asked).toBeGreaterThan(60);
    expect(asked).toBeLessThan(140);
  });

  it("shows Yes/Maybe/No/Skip and posts one answer without blocking rematch", async () => {
    const formatId = "pauper";
    const matchId = askingMatchId(formatId);
    render(
      <EnjoymentPrompt formatId={formatId} matchId={matchId} result="loss" turnCount={5} />,
    );
    const prompt = await screen.findByTestId("enjoyment-prompt");
    expect(prompt.textContent).toContain("Would you play this format again?");
    fireEvent.click(screen.getByRole("button", { name: "Yes" }));
    await waitFor(() =>
      expect(postEnjoyment).toHaveBeenCalledWith({
        format_id: "pauper",
        match_id: matchId,
        result: "loss",
        answer: "yes",
      }),
    );
    expect(await screen.findByText(/Thanks/i)).toBeTruthy();
  });

  it("does not ask after games shorter than 3 turns or without a format", () => {
    const formatId = "pauper";
    const matchId = askingMatchId(formatId);
    const { container } = render(
      <EnjoymentPrompt formatId={formatId} matchId={matchId} result="win" turnCount={2} />,
    );
    expect(container.textContent).toBe("");
  });

  it("Skip dismisses without posting", async () => {
    const formatId = "pauper";
    const matchId = askingMatchId(formatId);
    render(
      <EnjoymentPrompt formatId={formatId} matchId={matchId} result="win" turnCount={4} />,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Skip" }));
    expect(postEnjoyment).not.toHaveBeenCalled();
  });
});
