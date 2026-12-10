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

it.each(["tle", "free"])("keeps the room's %s setting when submitting the selected pair", async (setting) => {
  const user = userEvent.setup();
  const editions = [
    { id: "j25", name: "Foundations Jumpstart", source: "https://example.test/foundations" },
    { id: "tle", name: "Avatar: The Last Airbender", source: "https://example.test/avatar" },
  ];
  const themes = [
    { name: "Aang", color: "White", image: "https://example.test/aang.jpg" },
    { name: "Katara", color: "Blue", image: "https://example.test/katara.jpg" },
    { name: "Toph", color: "Green", image: "https://example.test/toph.jpg" },
  ];
  mocks.query.mockReset();
  mocks.navigate.mockClear();
  mocks.query.mockResolvedValueOnce(editions);
  const opponents = Array.from({ length: 3 }, (_, index) => ({
    edition: editions[0],
    themes: [
      { name: `Angels ${index}`, color: "White", image: "https://cards.scryfall.io/normal/front/7/6/76ce0bb4-0b40-4304-bfe3-bfe26eb2bbae.jpg" },
      { name: `Armed ${index}`, color: "Red", image: null },
    ],
  }));
  mocks.query.mockResolvedValueOnce({ edition: editions[1], themes, opponents, player_count: 4 });

  render(<MemoryRouter><JumpstartPage /></MemoryRouter>);
  await screen.findByRole("option", { name: "Avatar: The Last Airbender" });
  await user.selectOptions(screen.getByRole("combobox", { name: "Jumpstart edition" }), setting);
  await user.selectOptions(screen.getByRole("combobox", { name: "Number of bots" }), "3");
  await user.click(screen.getByRole("button", { name: "Open boosters" }));
  expect(mocks.query).toHaveBeenCalledWith("jumpstartOffer", expect.any(Number), 3, setting);
  const aang = await screen.findByRole("button", { name: "Aang White" });
  expect(screen.getByText("Avatar: The Last Airbender")).toBeVisible();
  const katara = screen.getByRole("button", { name: "Katara Blue" });
  const toph = screen.getByRole("button", { name: "Toph Green" });
  for (const [index, button] of [aang, katara, toph].entries()) {
    expect(button.querySelector("img")).toHaveAttribute("src", themes[index].image);
  }
  const start = screen.getByRole("button", { name: "Start match" });

  expect(start).toBeDisabled();
  await user.click(aang);
  expect(start).toBeDisabled();
  await user.click(katara);
  expect(toph).toBeDisabled();
  await user.click(katara);
  await user.click(toph);
  await user.click(start);

  expect(screen.getByRole("heading", { name: "Match decks" })).toBeVisible();
  expect(screen.getByText("Angels 0").closest("div")?.parentElement?.querySelector("img"))
    .toHaveAttribute("src", opponents[0].themes[0].image?.replace("/normal/", "/art_crop/"));
  expect(screen.getByText("Armed 2")).toBeInTheDocument();
  expect(mocks.navigate).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Skip intro" }));

  const seed = mocks.query.mock.calls.find(([name]) => name === "jumpstartOffer")?.[1];
  const jumpstart = { seed, bots: 3, edition: setting, picks: [0, 2] };
  expect(mocks.saveActiveGame).toHaveBeenCalledWith(expect.objectContaining({
    aiSeats: Array.from({ length: 3 }, () => ({ difficulty: "Medium", deckId: null })),
    jumpstart,
  }));
  expect(mocks.navigate).toHaveBeenCalledWith(
    expect.stringMatching(/\/game\/[^?]+\?mode=ai&format=Limited&players=4&source=jumpstart$/),
    expect.objectContaining({ state: expect.objectContaining({ jumpstart }) }),
  );
});

it("sends the difficulty chosen on the setup form to every bot", async () => {
  const user = userEvent.setup();
  const edition = { id: "tle", name: "Avatar: The Last Airbender", source: "https://example.test/avatar" };
  const themes = [
    { name: "Aang", color: "White", image: null },
    { name: "Katara", color: "Blue", image: null },
    { name: "Toph", color: "Green", image: null },
  ];
  const opponents = Array.from({ length: 2 }, (_, index) => ({
    edition,
    themes: [
      { name: `Angels ${index}`, color: "White", image: null },
      { name: `Armed ${index}`, color: "Red", image: null },
    ],
  }));
  mocks.query.mockReset();
  mocks.saveActiveGame.mockClear();
  mocks.query.mockResolvedValueOnce([edition]);
  mocks.query.mockResolvedValueOnce({ edition, themes, opponents, player_count: 3 });

  render(<MemoryRouter><JumpstartPage /></MemoryRouter>);
  await screen.findByRole("option", { name: "Avatar: The Last Airbender" });
  await user.selectOptions(screen.getByRole("combobox", { name: "Number of bots" }), "2");
  await user.click(screen.getByRole("button", { name: "Bot difficulty" }));
  await user.click(screen.getByRole("option", { name: "Hard" }));
  await user.click(screen.getByRole("button", { name: "Open boosters" }));
  await screen.findByRole("button", { name: "Aang White" });
  await user.click(screen.getByRole("button", { name: "Aang White" }));
  await user.click(screen.getByRole("button", { name: "Katara Blue" }));
  await user.click(screen.getByRole("button", { name: "Start match" }));
  await user.click(screen.getByRole("button", { name: "Skip intro" }));

  expect(mocks.saveActiveGame).toHaveBeenCalledWith(expect.objectContaining({
    difficulty: "Hard",
    aiSeats: Array.from({ length: 2 }, () => ({ difficulty: "Hard", deckId: null })),
  }));
});
