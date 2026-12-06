import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, expect, it, vi } from "vitest";

import { JumpstartPage } from "../JumpstartPage";

const mocks = vi.hoisted(() => ({
  navigate: vi.fn(),
  query: vi.fn(),
  saveActiveGame: vi.fn(),
}));

vi.mock("react-router", async (importOriginal) => ({
  ...(await importOriginal<typeof import("react-router")>()),
  useNavigate: () => mocks.navigate,
}));
vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: mocks.query }),
}));
vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: vi.fn() }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../stores/gameStore", () => ({
  saveActiveGame: mocks.saveActiveGame,
  useGameStore: { setState: vi.fn() },
}));

afterEach(cleanup);

it("opens three themes for the requested table and starts with exactly the selected pair", async () => {
  const user = userEvent.setup();
  const themes = [
    { name: "Angels", color: "White", image: "https://example.test/angels.jpg" },
    { name: "Ninjas", color: "Blue", image: "https://example.test/ninjas.jpg" },
    { name: "Elves", color: "Green", image: "https://example.test/elves.jpg" },
  ];
  mocks.query.mockResolvedValueOnce({ themes, player_count: 4 });

  render(<MemoryRouter><JumpstartPage /></MemoryRouter>);
  await user.selectOptions(screen.getByRole("combobox", { name: "Number of bots" }), "3");
  await user.click(screen.getByRole("button", { name: "Open boosters" }));
  expect(mocks.query).toHaveBeenCalledWith("jumpstartOffer", expect.any(Number), 3);
  const angels = await screen.findByRole("button", { name: "Angels White" });
  const ninjas = screen.getByRole("button", { name: "Ninjas Blue" });
  const elves = screen.getByRole("button", { name: "Elves Green" });
  for (const [index, button] of [angels, ninjas, elves].entries()) {
    expect(button.querySelector("img")).toHaveAttribute("src", themes[index].image);
  }
  const start = screen.getByRole("button", { name: "Start match" });

  expect(start).toBeDisabled();
  await user.click(angels);
  expect(start).toBeDisabled();
  await user.click(ninjas);
  expect(elves).toBeDisabled();
  await user.click(ninjas);
  await user.click(elves);
  await user.click(start);

  const seed = mocks.query.mock.calls[0][1];
  expect(mocks.saveActiveGame).toHaveBeenCalledWith(expect.objectContaining({
    aiSeats: Array.from({ length: 3 }, () => ({ difficulty: "Medium", deckId: null })),
    jumpstart: { seed, bots: 3, picks: [0, 2] },
  }));
  expect(mocks.navigate).toHaveBeenCalledWith(
    expect.stringMatching(/\/game\/[^?]+\?mode=ai&format=Limited&players=4&source=jumpstart$/),
    expect.objectContaining({ state: expect.objectContaining({ jumpstart: { seed, bots: 3, picks: [0, 2] } }) }),
  );
});
