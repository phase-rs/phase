import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  PremadeDecksResponse,
  SiteCatalogResponse,
  SiteFormatWithReadiness,
  SiteRotation,
} from "../../services/siteClient";

const apiMock = vi.hoisted(() => ({
  me: vi.fn(),
  catalog: vi.fn(),
  rotation: vi.fn(),
  premadeDecks: vi.fn(),
  interest: vi.fn(),
  quickMatch: vi.fn(),
}));

vi.mock("../../services/siteClient", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/siteClient")>();
  return { ...actual, siteApi: apiMock };
});

const queueState = vi.hoisted(() => ({
  status: "idle" as "idle" | "queued",
  format: null as string | null,
  onlyFaceNoUb: false,
  leave: vi.fn(),
  join: vi.fn(),
}));

vi.mock("../../stores/queueStore", () => ({
  useQueueStore: Object.assign(
    (selector: (state: typeof queueState) => unknown) => selector(queueState),
    { getState: () => queueState },
  ),
}));

const mpState = vi.hoisted(() => ({
  queueEnabled: false,
  ensureSocket: vi.fn(async () => null),
}));

vi.mock("../../stores/multiplayerStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../stores/multiplayerStore")>();
  const state = () => ({
    hostingServer: "http://game.test",
    sourceStatus: new Map([
      ["http://game.test", { serverInfo: { queueEnabled: mpState.queueEnabled } }],
    ]),
    ensureSubscriptionSocket: mpState.ensureSocket,
  });
  return {
    ...actual,
    useMultiplayerStore: Object.assign(
      (selector: (s: ReturnType<typeof state>) => unknown) => selector(state()),
      { getState: state },
    ),
  };
});

const launchAiGame = vi.hoisted(() => vi.fn());
vi.mock("../../services/aiGameLaunch", () => ({ launchAiGame }));

vi.mock("../../services/universesBeyond", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/universesBeyond")>();
  return {
    ...actual,
    loadUniversesBeyondCards: vi.fn(async () =>
      new Set(["lara croft, tomb raider", "aloy, savior of meridian", "deadpool, trading card"]),
    ),
  };
});

import { PlayPage } from "../PlayPage";
import { usePreferencesStore } from "../../stores/preferencesStore";

function fmt(
  id: string,
  name: string,
  extra: Partial<SiteFormatWithReadiness> = {},
): SiteFormatWithReadiness {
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
    ready: true,
    curated_decks: 4,
    ...extra,
  };
}

const FORMATS: SiteFormatWithReadiness[] = [
  fmt("heirloom", "Classic Heirloom", { source: "gatherling", sources: ["gatherling"], curated_decks: 9 }),
  fmt("pauper", "Pauper", { curated_decks: 4 }),
  fmt("premodern", "Premodern", { curated_decks: 4 }),
  fmt("standard", "Standard", { curated_decks: 2, queueable: false }),
  fmt("classic-heirloom", "Classic Heirloom (old)", {
    source: "gatherling",
    sources: ["gatherling"],
    ready: false,
    curated_decks: 0,
    queueable: false,
  }),
];

const catalog: SiteCatalogResponse = {
  version: 1,
  total: FORMATS.length,
  catalog_total: FORMATS.length,
  gatherling_count: 2,
  static_queue_ids: ["standard"],
  rotation_pool_ids: ["heirloom", "pauper", "premodern"],
  house_format_id: "heirloom",
  min_curated_decks: 4,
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
  house_format_id: "heirloom",
  house_interval_weeks: 2,
  heirloom_night: { weekday: "Thursday", time_utc: "19:00" },
  current: {
    week_index: 2570,
    week_start_unix: 1_797_811_200,
    season_index: 257,
    week_in_season: 0,
    cycle_index: 42,
    week_in_cycle: 50,
    slots: [
      {
        format_id: "heirloom",
        format_name: "Classic Heirloom",
        reason: "House favourite — featured every other week",
        interest: 0,
        floor: false,
        format: FORMATS[0],
      },
      {
        format_id: "pauper",
        format_name: "Pauper",
        reason: "Rotation pick",
        interest: 2,
        floor: false,
        format: FORMATS[1],
      },
      {
        format_id: "premodern",
        format_name: "Premodern",
        reason: "Community floor",
        interest: 4,
        floor: true,
        format: FORMATS[2],
      },
    ],
  },
  upcoming: [],
  interest: {},
};

function deck(id: string, name: string, formatId: string) {
  return {
    id,
    name,
    format_ids: [formatId],
    difficulty: "beginner",
    archetype: "aggro",
    plan: "Test plan.",
    main: [
      { name: "Lightning Bolt", count: 4 },
      { name: "Mountain", count: 56 },
    ],
    sideboard: [],
  };
}

const premadesByFormat: Record<string, PremadeDecksResponse> = {
  heirloom: {
    format_id: "heirloom",
    curated_count: 1,
    ready: true,
    min_curated_decks: 4,
    fallback_available: false,
    decks: [deck("heirloom-mono-red", "Heirloom Mono-Red", "heirloom")],
  },
  pauper: {
    format_id: "pauper",
    curated_count: 1,
    ready: true,
    min_curated_decks: 4,
    fallback_available: false,
    decks: [deck("pauper-burn", "Pauper Burn", "pauper")],
  },
  "classic-heirloom": {
    format_id: "classic-heirloom",
    curated_count: 0,
    ready: false,
    min_curated_decks: 4,
    fallback_available: false,
    decks: [],
  },
};

beforeEach(() => {
  Object.values(apiMock).forEach((fn) => fn.mockReset());
  apiMock.me.mockRejectedValue(new Error("not signed in"));
  apiMock.catalog.mockResolvedValue(catalog);
  apiMock.rotation.mockResolvedValue(rotation);
  apiMock.premadeDecks.mockImplementation(async (formatId: string) =>
    premadesByFormat[formatId] ?? {
      format_id: formatId,
      curated_count: 0,
      ready: false,
      min_curated_decks: 4,
      fallback_available: false,
      decks: [],
    },
  );
  apiMock.interest.mockResolvedValue({
    format_id: "premodern",
    season: 257,
    count: 5,
    floor_opt_ins: 4,
    meets_floor: true,
  });
  queueState.status = "idle";
  queueState.format = null;
  queueState.onlyFaceNoUb = false;
  queueState.leave.mockReset();
  queueState.join.mockReset();
  queueState.join.mockResolvedValue(true);
  mpState.queueEnabled = false;
  mpState.ensureSocket.mockReset();
  mpState.ensureSocket.mockResolvedValue(null);
  launchAiGame.mockReset();
  localStorage.clear();
  usePreferencesStore.setState({ universesBeyondBanned: true });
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
  it("opens on Heirloom with the house label, curated decks and library readiness", async () => {
    renderPage();
    expect(
      await screen.findByRole("heading", { name: /Heirloom is the house format/i }),
    ).toBeTruthy();
    expect((await screen.findAllByText(/House favourite/)).length).toBeGreaterThan(0);
    expect(screen.getByLabelText("Format")).toHaveProperty("value", "heirloom");
    expect(
      await screen.findByRole("heading", { name: /Ready-to-play decks for Classic Heirloom/i }),
    ).toBeTruthy();
    expect(screen.getByText("Heirloom Mono-Red")).toBeTruthy();
    expect(screen.queryByText(/60-Mountain/i)).toBeNull();
    expect(screen.getByText(/curated, legal loaner decks/)).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: /Gatherling \(150\)/i }));
    expect(screen.getByTestId("format-count").textContent).toBe("2 shown");
  });

  it("Heirloom Play now launches a local practice game and saves the loaner as active", async () => {
    renderPage();
    const button = await screen.findByRole("button", { name: /Play now — free loaner deck \(vs AI\)/i });
    fireEvent.click(button);
    await waitFor(() => expect(launchAiGame).toHaveBeenCalledTimes(1));
    expect(queueState.join).not.toHaveBeenCalled();
    expect(await screen.findByTestId("action-note")).toBeTruthy();
    const call = launchAiGame.mock.calls[0];
    expect(call[1].query).toContain("source=playpage");
    expect(call[1].formatConfig.format).toBe("Legacy");
    expect(call[1].formatConfig.universes_beyond).toBe("banned");
  });

  it("ready online formats also launch practice vs AI with the chosen loaner", async () => {
    renderPage();
    await screen.findAllByText(/House favourite/);
    fireEvent.change(screen.getByLabelText("Format"), { target: { value: "pauper" } });
    const button = await screen.findByRole("button", {
      name: /Play now — free loaner deck \(vs AI\)/i,
    });
    fireEvent.click(button);
    await waitFor(() => expect(launchAiGame).toHaveBeenCalledTimes(1));
    expect(queueState.join).not.toHaveBeenCalled();
    const call = launchAiGame.mock.calls[0];
    expect(call[1].formatConfig.universes_beyond).toBe("banned");
  });

  it("opts into Universes Beyond cards only when Allow is checked", async () => {
    renderPage();
    await screen.findAllByText(/House favourite/);
    fireEvent.change(screen.getByLabelText("Format"), { target: { value: "pauper" } });
    const checkbox = await screen.findByLabelText("Allow Universes Beyond cards");
    expect((checkbox as HTMLInputElement).checked).toBe(false);
    expect(screen.getByText(/Off by default/)).toBeTruthy();
    fireEvent.click(checkbox);
    expect((checkbox as HTMLInputElement).checked).toBe(true);
    fireEvent.click(
      await screen.findByRole("button", { name: /Play now — free loaner deck \(vs AI\)/i }),
    );
    await waitFor(() => expect(launchAiGame).toHaveBeenCalledTimes(1));
    expect(launchAiGame.mock.calls[0][1].formatConfig.universes_beyond).toBe("allowed");
    expect(queueState.join).not.toHaveBeenCalled();
  });

  it("blocks a UB loaner under the non-UB default until Allow is checked", async () => {
    const ubDeck = deck("pauper-ub", "Pauper Crossover", "pauper");
    ubDeck.main.push({ name: "Lara Croft, Tomb Raider", count: 1 });
    apiMock.premadeDecks.mockImplementation(async (formatId: string) =>
      formatId === "pauper"
        ? {
            format_id: "pauper",
            curated_count: 1,
            ready: true,
            min_curated_decks: 4,
            fallback_available: false,
            decks: [ubDeck],
          }
        : (premadesByFormat[formatId] ?? {
            format_id: formatId,
            curated_count: 0,
            ready: false,
            min_curated_decks: 4,
            fallback_available: false,
            decks: [],
          }),
    );
    renderPage();
    await screen.findAllByText(/House favourite/);
    fireEvent.change(screen.getByLabelText("Format"), { target: { value: "pauper" } });
    const checkbox = await screen.findByLabelText("Allow Universes Beyond cards");
    expect((checkbox as HTMLInputElement).checked).toBe(false);
    fireEvent.click(
      await screen.findByRole("button", { name: /Play now — free loaner deck \(vs AI\)/i }),
    );
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toMatch(/contains a Universes Beyond card/);
    expect(launchAiGame).not.toHaveBeenCalled();

    fireEvent.click(checkbox);
    fireEvent.click(
      await screen.findByRole("button", { name: /Play now — free loaner deck \(vs AI\)/i }),
    );
    await waitFor(() => expect(launchAiGame).toHaveBeenCalledTimes(1));
    expect(launchAiGame.mock.calls[0][1].formatConfig.universes_beyond).toBe("allowed");
    expect(queueState.join).not.toHaveBeenCalled();
  });

  it("offers an explicit widen action after a long clean-opponent wait", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      queueState.status = "queued";
      queueState.format = "Pauper";
      queueState.onlyFaceNoUb = true;
      usePreferencesStore.setState({ universesBeyondBanned: true });
      renderPage();
      await screen.findAllByText(/House favourite/);
      fireEvent.change(screen.getByLabelText("Format"), { target: { value: "pauper" } });
      await screen.findByTestId("queue-status");
      expect(screen.queryByRole("button", { name: /Widen search to any deck/i })).toBeNull();
      await vi.advanceTimersByTimeAsync(45_100);
      const widen = await screen.findByRole("button", { name: /Widen search to any deck/i });
      expect(widen).toBeTruthy();
      fireEvent.click(widen);
      await waitFor(() =>
        expect(queueState.join).toHaveBeenCalledWith("Pauper", "http://game.test", {
          onlyFaceNoUb: false,
          deckHasUb: false,
        }),
      );
      expect(queueState.leave).toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("offers Play online and joins the game-server queue when the server advertises a queue", async () => {
    mpState.queueEnabled = true;
    renderPage();
    await screen.findAllByText(/House favourite/);
    fireEvent.change(screen.getByLabelText("Format"), { target: { value: "pauper" } });
    const online = await screen.findByRole("button", {
      name: /Play online — free loaner deck/i,
    });
    expect(screen.getByRole("button", { name: /Practice vs AI/i })).toBeTruthy();
    fireEvent.click(online);
    await waitFor(() =>
      expect(queueState.join).toHaveBeenCalledWith("Pauper", "http://game.test", {
        onlyFaceNoUb: true,
        deckHasUb: false,
      }),
    );
    expect(mpState.ensureSocket).toHaveBeenCalledWith("http://game.test");
    expect(launchAiGame).not.toHaveBeenCalled();
    expect((await screen.findByTestId("action-note")).textContent).toMatch(
      /Searching for a Pauper opponent/,
    );
  });

  it("Quick Match queues an engine-supported format and excludes Heirloom online", async () => {
    mpState.queueEnabled = true;
    apiMock.quickMatch.mockResolvedValue({
      recommended: {
        format_id: "pauper",
        name: "Pauper",
        waiting: 1,
        curated_count: 4,
        reason: "1 player(s) already waiting",
      },
      excluded: ["heirloom", "classic-heirloom"],
      ready_formats: 3,
    });
    renderPage();
    await screen.findAllByText(/House favourite/);
    fireEvent.click(screen.getByRole("button", { name: /Quick Match/i }));
    await waitFor(() =>
      expect(apiMock.quickMatch).toHaveBeenCalledWith(["heirloom", "classic-heirloom"]),
    );
    await waitFor(() => expect(queueState.join).toHaveBeenCalledTimes(1));
    expect(queueState.join.mock.calls[0][0]).toBe("Pauper");
    expect(launchAiGame).not.toHaveBeenCalled();
    expect((await screen.findByTestId("action-note")).textContent).toMatch(
      /Joining the Pauper queue/,
    );
  });

  it("library-only formats cannot start play and never get a placeholder deck", async () => {
    renderPage();
    await screen.findAllByText(/House favourite/);
    fireEvent.change(screen.getByLabelText("Format"), {
      target: { value: "classic-heirloom" },
    });
    await waitFor(() =>
      expect(screen.getByText(/is in the library with 0\/4 curated decks/i)).toBeTruthy(),
    );
    expect(screen.queryByRole("button", { name: /Play online/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /practice vs AI/i })).toBeNull();
    expect(screen.queryByRole("heading", { name: /Ready-to-play decks/i })).toBeNull();
  });

  it("votes for a format and reflects the floor result", async () => {
    renderPage();
    const vote = await screen.findAllByRole("button", { name: /^Vote$/ });
    fireEvent.click(vote[0]);
    await waitFor(() => expect(apiMock.interest).toHaveBeenCalledWith("heirloom"));
    expect(await screen.findByTestId("action-note")).toBeTruthy();
  });

  it("Quick Match asks the house recommendation and launches practice vs AI", async () => {
    apiMock.quickMatch.mockResolvedValue({
      recommended: {
        format_id: "pauper",
        name: "Pauper",
        waiting: 1,
        curated_count: 4,
        reason: "1 player(s) already waiting",
      },
      excluded: [],
      ready_formats: 3,
    });
    renderPage();
    await screen.findAllByText(/House favourite/);
    fireEvent.click(screen.getByRole("button", { name: /Quick Match/i }));
    await waitFor(() => expect(apiMock.quickMatch).toHaveBeenCalledWith([]));
    await waitFor(() => expect(launchAiGame).toHaveBeenCalledTimes(1));
    expect(queueState.join).not.toHaveBeenCalled();
    expect((await screen.findByTestId("action-note")).textContent).toMatch(
      /Quick Match picked Pauper/,
    );
  });

  it("shows the active queue with practice-while-waiting and leave controls", async () => {
    queueState.status = "queued";
    queueState.format = "Pauper";
    renderPage();
    expect(await screen.findByTestId("queue-status")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /Practice vs AI while waiting/i }));
    await waitFor(() => expect(launchAiGame).toHaveBeenCalledTimes(1));
    expect(queueState.join).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: /Leave queue/i }));
    expect(queueState.leave).toHaveBeenCalledTimes(1);
  });
});
