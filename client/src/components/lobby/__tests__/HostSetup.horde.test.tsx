import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

const testPreparationEpoch = { current: 0, invalidate() { this.current += 1; } };

// Same WebStorage shadowing workaround as HostSetup.test.tsx.
const localStorageItems = vi.hoisted(() => {
  const items = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => items.get(key) ?? null,
      setItem: (key: string, value: string) => {
        items.set(key, value);
      },
      removeItem: (key: string) => {
        items.delete(key);
      },
      clear: () => {
        items.clear();
      },
      key: (index: number) => [...items.keys()][index] ?? null,
      get length() {
        return items.size;
      },
    },
  });
  return items;
});

vi.mock("../../../adapter/wasm-adapter", () => ({
  getHostAdapter: () => ({}),
}));

// The engine's `FormatConfig::horde_seating` answer, stubbed per roster: the
// rule itself is pinned by the engine's own tests, so these tests check that
// the lobby renders and submits exactly what the engine reports.
const hordeSeating = vi.hoisted(() => {
  const single = { roster_size: 1, min_players: 2, reserved_seats: [1], anchor: null, designated_seats: [] };
  return { single, query: vi.fn() };
});
vi.mock("../../../services/engineRuntime", async () => ({
  ...(await vi.importActual<typeof import("../../../services/engineRuntime")>("../../../services/engineRuntime")),
  bestOfThreeCeilingForFormat: vi.fn(async () => "Bo1"),
  deckSupplyForFormat: vi.fn(async () => "PlayerBuilt"),
  hordeSeatingForFormat: hordeSeating.query,
}));

const catalogState = vi.hoisted(() => ({ candidates: [] as unknown[] }));
vi.mock("../../../services/aiDeckCatalog", async () => ({
  ...(await vi.importActual<typeof import("../../../services/aiDeckCatalog")>("../../../services/aiDeckCatalog")),
  useAiDeckCatalog: () => ({ candidates: catalogState.candidates, allCandidates: catalogState.candidates, loading: false, error: null }),
}));

import { HostSetup } from "../HostSetup";
import * as serverDirectory from "../../../services/serverDirectory";
import type { AiDeckCandidate } from "../../../services/aiDeckCatalog";
import { FORMAT_DEFAULTS, useMultiplayerStore } from "../../../stores/multiplayerStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { suppliedAiDeckChoice } from "../../../services/pileSource";
import { LOBBY_PROTOCOL_VERSION, PROTOCOL_VERSION } from "../../../adapter/ws-adapter";
import { DEFAULT_MULTIPLAYER_SERVER_URL } from "../../../config/multiplayerServer";
import { refuseRealWebSockets } from "../../../test/helpers/refusingWebSocket";

function candidate(
  id: string,
  overrides: Partial<AiDeckCandidate> = {},
): AiDeckCandidate {
  return {
    id,
    name: id,
    source: { type: "precon", deckId: id, code: "TST" },
    deck: { main: [{ name: `${id} Card`, count: 60 }], sideboard: [] },
    coveragePct: 100,
    archetype: null,
    bracket: null,
    declaredBracket: null,
    comboDeclaration: { kind: "undeclared" },
    ...overrides,
  };
}

function renderHostSetup(onHost = vi.fn().mockResolvedValue(false)) {
  render(<HostSetup preparationEpoch={testPreparationEpoch} onHost={onHost} onBack={vi.fn()} connectionMode="server" onConnectionModeChange={vi.fn()} />);
  return onHost;
}

async function selectHorde(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "Format" }));
  await user.click(screen.getByRole("option", { name: "Horde" }));
  // The reservation renders once the engine's seating answer arrives.
  await screen.findByText("Reserved seats play the Horde deck (AI) and cannot be changed to human.");
}

describe("HostSetup — Horde seat reservation", () => {
  beforeEach(() => {
    refuseRealWebSockets();
    vi.spyOn(serverDirectory, "refreshServerDirectory").mockResolvedValue(undefined);
    vi.spyOn(useMultiplayerStore.getState(), "ensureSubscriptionSocket").mockResolvedValue(null);
    localStorageItems.clear();
    usePreferencesStore.setState({ artChain: [], artOverrides: {}, cedhMode: false });
    catalogState.candidates = [candidate("Alpha"), candidate("Bravo")];
    hordeSeating.query.mockReset();
    hordeSeating.query.mockResolvedValue(hordeSeating.single);
    usePreferencesStore.getState().setAiArchetypeFilter("Any");
    usePreferencesStore.getState().setAiCoverageFloor(50);
    usePreferencesStore.getState().setAiBracketFilter([]);
    useMultiplayerStore.setState({
      displayName: "",
      formatConfig: null,
      lastHostConfig: null,
      userLobbySources: [],
      sourceStatus: new Map([[DEFAULT_MULTIPLAYER_SERVER_URL, {
        state: "open", playerCount: 0,
        serverInfo: {
          version: "test", buildCommit: "test", mode: "Full",
          protocolVersion: PROTOCOL_VERSION, lobbyProtocolVersion: LOBBY_PROTOCOL_VERSION,
        },
      }]]),
      directorySources: [],
      disabledDirectorySources: [],
    });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("reserves the first seat after the host as the AI Horde with a locked badge", async () => {
    const user = userEvent.setup();
    renderHostSetup();
    await selectHorde(user);

    // The 2-seat default is host + Horde: no Human/AI toggle anywhere (the
    // only other seat is the reserved Horde), the badge names it, and the
    // hint says the seat count includes the Horde deck.
    expect(screen.queryByRole("button", { name: "Human" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "AI" })).not.toBeInTheDocument();
    // The format trigger label plus the one Horde badge (both render "Horde" in a span).
    expect(screen.getAllByText("Horde", { selector: "span" })).toHaveLength(2);
    // The seat count is labeled as including the Horde, so a host cannot
    // read "2 seats" as "me plus my friend".
    expect(screen.getByText("Players (including Horde)")).toBeInTheDocument();
    expect(screen.getByText("Seat count includes the self-piloting Horde deck (AI).")).toBeInTheDocument();
    expect(screen.getByText("Reserved seats play the Horde deck (AI) and cannot be changed to human.")).toBeInTheDocument();
    // The Horde seat submits the supplied placeholder, so it gets no deck picker.
    expect(screen.queryByRole("button", { name: "Deck" })).not.toBeInTheDocument();
  });

  it("keeps the reservation on the first seat after the host as the count grows for co-op", async () => {
    const user = userEvent.setup();
    renderHostSetup();
    await selectHorde(user);

    await user.click(screen.getByRole("button", { name: "3" }));

    // Seat 1 is the Horde; seat 2 stays a human seat the partner joins.
    expect(screen.getByRole("button", { name: "Human" })).toBeInTheDocument();
    expect(screen.getAllByText("Horde", { selector: "span" })).toHaveLength(2);
  });

  it("submits the Horde seat with the supplied placeholder deck", async () => {
    const user = userEvent.setup();
    const onHost = renderHostSetup();
    await selectHorde(user);

    await user.click(screen.getByRole("button", { name: "3" }));
    await user.click(screen.getByRole("button", { name: "Host Game" }));

    expect(onHost).toHaveBeenCalledTimes(1);
    const { aiSeats, formatConfig } = onHost.mock.calls[0][0];
    expect(formatConfig).toMatchObject({ format: "Horde", max_players: 3 });
    expect(aiSeats).toEqual([
      expect.objectContaining({
        seatIndex: 1,
        difficulty: "Medium",
        deck: suppliedAiDeckChoice().choice,
      }),
    ]);
  });

  it("keeps the placeholder on the Horde when an AI survivor is added later", async () => {
    const user = userEvent.setup();
    const onHost = renderHostSetup();
    await selectHorde(user);

    // Seat 2 becomes an AI survivor ally; seat 1 stays the reserved Horde.
    // The engine anchors the Horde on the LOWEST AI run, so the placeholder
    // must ride seat 1 — a reservation at the end would let this survivor
    // steal the designation and strand the Horde seat on an empty library.
    await user.click(screen.getByRole("button", { name: "3" }));
    await user.click(screen.getByRole("button", { name: "Human" }));
    await user.click(screen.getByRole("button", { name: "Host Game" }));

    expect(onHost).toHaveBeenCalledTimes(1);
    const { aiSeats } = onHost.mock.calls[0][0];
    expect(aiSeats).toHaveLength(2);
    const horde = aiSeats.find((seat: { seatIndex: number }) => seat.seatIndex === 1);
    const survivor = aiSeats.find((seat: { seatIndex: number }) => seat.seatIndex === 2);
    expect(horde.deck).toEqual(suppliedAiDeckChoice().choice);
    expect(survivor.deck.type).toBe("DeckList");
    expect(survivor.deck.data.main_deck.length).toBeGreaterThan(0);
  });

  it("hosts with an empty AI catalog — the Horde seat needs no catalog deck", async () => {
    const user = userEvent.setup();
    // No survivor-compatible saved deck: the catalog scan comes back empty.
    catalogState.candidates = [];
    const onHost = renderHostSetup();
    await selectHorde(user);

    // The catalog gate must not block: the only AI seat submits the
    // placeholder, and the draw must not crash over the empty catalog.
    expect(screen.getByRole("button", { name: "Host Game" })).not.toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Host Game" }));

    expect(onHost).toHaveBeenCalledTimes(1);
    const { aiSeats } = onHost.mock.calls[0][0];
    expect(aiSeats).toEqual([
      expect.objectContaining({ seatIndex: 1, deck: suppliedAiDeckChoice().choice }),
    ]);
  });

  it("keeps a difficulty change on the synthesized Horde seat", async () => {
    const user = userEvent.setup();
    const onHost = renderHostSetup();
    await selectHorde(user);

    // The reservation synthesizes seat 1 (no `aiSeats` entry), yet its
    // difficulty menu is live — picking Hard must insert the seat rather
    // than dropping the change and submitting the synthesized Medium.
    const difficultyButton = screen.getByRole("button", { name: "AI difficulty" });
    expect(difficultyButton).toHaveTextContent("Medium");
    await user.click(difficultyButton);
    await user.click(screen.getByRole("option", { name: "Hard" }));
    expect(difficultyButton).toHaveTextContent("Hard");

    await user.click(screen.getByRole("button", { name: "Host Game" }));
    expect(onHost).toHaveBeenCalledTimes(1);
    const { aiSeats } = onHost.mock.calls[0][0];
    expect(aiSeats).toEqual([
      expect.objectContaining({ seatIndex: 1, difficulty: "Hard", deck: suppliedAiDeckChoice().choice }),
    ]);
  });

  it("coerces a remembered cEDH difficulty off the Horde seat", async () => {
    const user = userEvent.setup();
    useMultiplayerStore.setState({
      lastHostConfig: {
        format: "Horde",
        formatConfig: FORMAT_DEFAULTS.Horde,
        savedCustomFormatId: null,
        playerCount: 2,
        matchType: "Bo1",
        loopDetection: { type: "Off" },
        isPublic: true,
        startWhenFull: true,
        ranked: false,
        aiSeats: [{ seatIndex: 1, difficulty: "CEDH", deckName: null }],
      },
    });
    const onHost = renderHostSetup();

    // A cEDH tag on the Horde seat would make the server's bracket gate
    // refuse the placeholder every start, so the reservation coerces it.
    // Host stays disabled until the engine's seating answer lands.
    const hostButton = screen.getByRole("button", { name: "Host Game" });
    await waitFor(() => expect(hostButton).toBeEnabled());
    await user.click(hostButton);
    expect(onHost).toHaveBeenCalledTimes(1);
    const { aiSeats } = onHost.mock.calls[0][0];
    expect(aiSeats).toEqual([expect.objectContaining({ seatIndex: 1, difficulty: "Medium" })]);
  });

  it("waits for the seating answer, explains a refusal, and re-enables Host once the input is fixed", async () => {
    const user = userEvent.setup();
    // The engine refuses a starting life above its limit; it answers any
    // other config. The first answer is held to observe the pending state.
    let releaseFirst!: () => void;
    const firstAnswer = new Promise<void>((done) => { releaseFirst = done; });
    let calls = 0;
    hordeSeating.query.mockImplementation(async (config: { starting_life: number }) => {
      calls += 1;
      if (calls === 1) await firstAnswer;
      if (config.starting_life > 1_000_000) {
        throw new Error("Invalid FormatConfig: starting_life 1000001 exceeds 1000000");
      }
      return hordeSeating.single;
    });
    renderHostSetup();
    await user.click(screen.getByRole("button", { name: "Format" }));
    await user.click(screen.getByRole("option", { name: "Horde" }));
    const hostButton = screen.getByRole("button", { name: "Host Game" });

    // Pending: Host waits, and no refusal is claimed.
    await waitFor(() => expect(calls).toBe(1));
    expect(hostButton).toBeDisabled();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    releaseFirst();
    await waitFor(() => expect(hostButton).toBeEnabled());

    // Refused: Host is disabled and the alert names the engine's reason.
    const life = screen.getByLabelText("Starting Life");
    await user.clear(life);
    await user.type(life, "1000001");
    await user.tab();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("starting_life 1000001 exceeds 1000000");
    expect(hostButton).toBeDisabled();

    // Fixed: the stale refusal clears and Host comes back.
    await user.clear(life);
    await user.type(life, "20");
    await user.tab();
    await waitFor(() => expect(hostButton).toBeEnabled());
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
