import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { PremadeDecksResponse, SiteCatalogResponse, SiteFormat, SiteRotation } from "../../services/siteClient";

const apiMock = vi.hoisted(() => ({
  me: vi.fn(),
  economy: vi.fn(),
  catalog: vi.fn(),
  rotation: vi.fn(),
  premadeDecks: vi.fn(),
  joinQueue: vi.fn(),
  interest: vi.fn(),
  pollQueue: vi.fn(),
}));

vi.mock("../../services/siteClient", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/siteClient")>();
  return { ...actual, siteApi: apiMock };
});

import { PlayPage } from "../PlayPage";

function fmt(id: string, name: string, extra: Partial<SiteFormat> = {}): SiteFormat {
  return {
    id,
    name,
    source: "usual",
    sources: ["usual"],
    category: "constructed",
    seats: 2,
    queueable: true,
    rotatable: false,
    status: "live",
    description: `${name} description`,
    ...extra,
  };
}

const FORMATS: SiteFormat[] = [
  fmt("standard", "Standard"),
  fmt("pioneer", "Pioneer"),
  fmt("classic-heirloom", "Classic Heirloom", { source: "gatherling", sources: ["gatherling"], category: "constructed" }),
  fmt("gatherling-modern", "Gatherling Modern", { source: "gatherling", sources: ["gatherling"] }),
];

const catalog: SiteCatalogResponse = {
  version: 1,
  total: FORMATS.length,
  catalog_total: FORMATS.length,
  gatherling_count: 2,
  static_queue_ids: ["standard"],
  slots_per_week: 3,
  season_weeks: 10,
  rotation_cycle_weeks: 60,
  floor_opt_ins: 4,
  formats: FORMATS,
};

const rotation: SiteRotation = {
  now_ms: 1_798_200_000_000,
  current_week_unix: 2570,
  week_start_unix: 1_797_811_200,
  slots_per_week: 3,
  season_weeks: 10,
  floor_opt_ins: 4,
  static_queue_ids: ["standard"],
  current: {
    week_index: 2570,
    week_start_unix: 1_797_811_200,
    season_index: 257,
    week_in_season: 0,
    cycle_index: 42,
    week_in_cycle: 50,
    slots: [
      { format_id: "standard", format_name: "Standard", reason: "Static queue", interest: 0, floor: false, format: FORMATS[0] },
      { format_id: "pioneer", format_name: "Pioneer", reason: "Rotation pick", interest: 2, floor: false, format: FORMATS[1] },
      { format_id: "classic-heirloom", format_name: "Classic Heirloom", reason: "Community floor", interest: 4, floor: true, format: FORMATS[2] },
    ],
  },
  upcoming: [],
  interest: {},
};

const standardPremades: PremadeDecksResponse = {
  format_id: "standard",
  fallback_available: true,
  decks: [
    {
      id: "standard-mono-red",
      name: "Standard Mono-Red",
      format_ids: ["standard"],
      difficulty: "beginner",
      archetype: "aggro",
      plan: "Attack early.",
      main: [{ name: "Mountain", count: 60 }],
      sideboard: [],
    },
    {
      id: "loaner-basic-mountains",
      name: "Instant Loaner — Basic Mountains",
      format_ids: ["standard"],
      difficulty: "beginner",
      archetype: "loaner",
      plan: "Fallback loaner.",
      main: [{ name: "Mountain", count: 60 }],
      sideboard: [],
      fallback: true,
    },
  ],
};

const heirloomPremades: PremadeDecksResponse = {
  format_id: "classic-heirloom",
  fallback_available: true,
  decks: [
    {
      id: "loaner-basic-mountains",
      name: "Instant Loaner — Basic Mountains",
      format_ids: ["classic-heirloom"],
      difficulty: "beginner",
      archetype: "loaner",
      plan: "Fallback loaner.",
      main: [{ name: "Mountain", count: 60 }],
      sideboard: [],
      fallback: true,
    },
  ],
};

beforeEach(() => {
  Object.values(apiMock).forEach((fn) => fn.mockReset());
  apiMock.me.mockRejectedValue(new Error("not signed in"));
  apiMock.catalog.mockResolvedValue(catalog);
  apiMock.rotation.mockResolvedValue(rotation);
  apiMock.premadeDecks.mockImplementation(async (formatId: string) =>
    formatId === "classic-heirloom" ? heirloomPremades : standardPremades,
  );
  apiMock.joinQueue.mockResolvedValue({
    entry_id: "entry-1",
    format_id: "standard",
    universes_beyond: false,
    status: "waiting",
    match_token: null,
    opponent: null,
    deck_kind: "premade",
    premade_id: "standard-mono-red",
  });
  apiMock.interest.mockResolvedValue({ format_id: "classic-heirloom", season: 257, count: 5, floor_opt_ins: 4, meets_floor: true });
  apiMock.pollQueue.mockResolvedValue({
    entry_id: "entry-1",
    format_id: "standard",
    universes_beyond: false,
    status: "waiting",
    match_token: null,
    opponent: null,
    deck_kind: "premade",
    premade_id: "standard-mono-red",
  });
});

afterEach(cleanup);

function renderPage() {
  return render(
    <MemoryRouter>
      <PlayPage />
    </MemoryRouter>,
  );
}

describe("PlayPage", () => {
  it("shows the no-deck-required hero, Spotlight slots and the 150-format library", async () => {
    renderPage();
    expect(await screen.findByRole("heading", { name: /No deck building required/i })).toBeTruthy();
    expect((await screen.findAllByText(/Community floor/)).length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: /Play now — free loaner deck/i })).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: /Gatherling \(150\)/i }));
    expect(screen.getByTestId("format-count").textContent).toBe("2 shown");
  });

  it("Play now joins a queue with a premade loaner deck and no deck builder", async () => {
    renderPage();
    const playButton = await screen.findByRole("button", { name: /Play now — free loaner deck/i });
    await waitFor(() => expect((playButton as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(playButton);
    await waitFor(() => expect(apiMock.joinQueue).toHaveBeenCalledTimes(1));
    expect(apiMock.joinQueue).toHaveBeenCalledWith({
      format_id: "standard",
      universes_beyond: false,
      deck: { kind: "premade", premade_id: "standard-mono-red" },
    });
    expect((await screen.findByTestId("queue-status")).textContent).toMatch(/Waiting for an opponent/);
  });

  it("uses the server-generated loaner with no deck when a format has no curated deck", async () => {
    renderPage();
    const select = await screen.findByLabelText("Format");
    await waitFor(() => expect((screen.getByRole("button", { name: /Play now — free loaner deck/i }) as HTMLButtonElement).disabled).toBe(false));
    fireEvent.change(select, { target: { value: "classic-heirloom" } });
    await screen.findByRole("heading", { name: /Ready-to-play decks for Classic Heirloom/i });
    fireEvent.click(screen.getByRole("button", { name: /Play now — free loaner deck/i }));
    await waitFor(() => expect(apiMock.joinQueue).toHaveBeenCalledTimes(1));
    const body = apiMock.joinQueue.mock.calls[0][0] as Record<string, unknown>;
    expect(body.format_id).toBe("classic-heirloom");
    expect(body).not.toHaveProperty("deck");
  });

  it("votes for a format to lower the fairness floor", async () => {
    renderPage();
    const vote = await screen.findByRole("button", { name: /Vote for Classic Heirloom/i });
    fireEvent.click(vote);
    await waitFor(() => expect(apiMock.interest).toHaveBeenCalledWith("classic-heirloom"));
    expect(await screen.findByText(/5\/4 votes/i)).toBeTruthy();
  });

  it("sends the Universes Beyond policy with the queue join", async () => {
    renderPage();
    await screen.findByRole("heading", { name: /No deck building required/i });
    fireEvent.click(screen.getByLabelText(/Universes Beyond allowed/i));
    const playButton = screen.getByRole("button", { name: /Play now — free loaner deck/i });
    await waitFor(() => expect((playButton as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(playButton);
    await waitFor(() => expect(apiMock.joinQueue).toHaveBeenCalledTimes(1));
    expect(apiMock.joinQueue.mock.calls[0][0]).toMatchObject({ format_id: "standard", universes_beyond: true });
  });
});
