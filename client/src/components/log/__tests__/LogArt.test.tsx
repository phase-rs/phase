import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameLogEntry, LogSegment, TokenImageRef } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useConnectivityStore } from "../../../stores/connectivityStore.ts";
import { loadScryfallData, type LogArtCard } from "../../../services/scryfall.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildFormatConfig, buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { LogDividerRow } from "../LogDividerRow.tsx";
import { LogEntry } from "../LogEntry.tsx";
import { logRuns } from "../../../viewmodel/logFormatting.ts";
import { filterLogEntries } from "../../../viewmodel/logSearch.ts";
import { setSyntheticViewerName } from "../../../viewmodel/playerNames.ts";

const images = vi.hoisted(() => vi.fn());
const known = vi.hoisted(() => new Map<string, LogArtCard>());

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: (name: string, options: { faceIndex: number; size: string }) => {
    images(name, options);
    return { src: `${name}-${options.faceIndex}.jpg`, isLoading: false };
  },
}));
vi.mock("../../../services/scryfall.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../services/scryfall.ts")>()),
  loadScryfallData: vi.fn(async () => null),
  logArtCard: (name: string) => known.get(name) ?? null,
  // The token's picture is of the name the row prints.
  fetchTokenImageAssetByRef: () => Promise.resolve({ src: "token.jpg", faceIndex: 0 }),
}));

const card = (name: string): LogSegment => ({ type: "CardName", value: { name, object_id: 7 } });

function entry(segments: LogSegment[], visibility: "Public" | "HiddenInformation" = "Public"): GameLogEntry {
  return {
    seq: 1,
    turn: 4,
    phase: "PreCombatMain",
    category: "Stack",
    segments,
    presentation: { importance: "Essential", tone: "Neutral", boundary: "None", visibility },
  };
}

const art = (container: HTMLElement) => container.querySelector<HTMLElement>("[data-log-art]");

describe("log row art", () => {
  beforeEach(() => {
    // Every tile counts as on screen.
    vi.stubGlobal("IntersectionObserver", undefined);
    images.mockClear();
    vi.mocked(loadScryfallData).mockClear();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    known.clear();
    known.set("Lightning Bolt", { name: "Lightning Bolt", faceIndex: 0, colors: ["R"] });
    known.set("Island", { name: "Island", faceIndex: 0, colors: [] });
    known.set("Insectile Aberration", { name: "Delver // Insectile", faceIndex: 1, faceName: "insectile aberration", colors: ["U"] });
  });
  afterEach(() => {
    cleanup();
    useConnectivityStore.setState({ forcedOffline: false });
    vi.unstubAllGlobals();
  });

  it("shows the art of the first card the sentence names, without reading it", async () => {
    const { container } = render(<LogEntry entry={entry([card("Lightning Bolt"), card("Island")])} />);
    await waitFor(() => expect(art(container)?.querySelector("img")).toHaveAttribute("src", "Lightning Bolt-0.jpg"));
    expect(art(container)).toHaveAttribute("aria-hidden", "true");
    expect(images).not.toHaveBeenCalledWith("Island", expect.anything());
  });

  it("keeps the text row and drops a broken ordinary thumbnail", async () => {
    const row = entry([card("Lightning Bolt")]);
    const { container, rerender } = render(<LogEntry entry={row} />);
    await waitFor(() => expect(art(container)?.querySelector("img")).toBeInTheDocument());
    fireEvent.error(art(container)!.querySelector("img")!);
    expect(screen.getByRole("listitem")).toHaveTextContent("Lightning Bolt");
    expect(art(container)).toBeNull();

    rerender(<LogEntry entry={{ ...row }} />);
    await act(async () => {});
    expect(art(container)).toBeNull();
    expect(loadScryfallData).toHaveBeenCalledTimes(1);
  });

  it("reads only cached catalog data offline and fills a mounted card tile when online", async () => {
    known.delete("Island");
    useConnectivityStore.setState({ forcedOffline: true });
    vi.mocked(loadScryfallData).mockImplementationOnce(async () => null)
      .mockImplementationOnce(async () => {
        known.set("Island", { name: "Island", faceIndex: 0, colors: [] });
        return null;
      });
    const { container } = render(<LogEntry entry={entry([card("Island")])} />);
    await act(async () => {});
    expect(loadScryfallData).toHaveBeenCalledWith({ cacheOnly: true });
    expect(art(container)?.querySelector("img")).toBeNull();

    act(() => useConnectivityStore.setState({ forcedOffline: false }));
    await waitFor(() => expect(art(container)?.querySelector("img")).toHaveAttribute("src", "Island-0.jpg"));
    expect(loadScryfallData).toHaveBeenLastCalledWith({ cacheOnly: false });
  });

  it("drops the art when the same row is replayed with another or no name", async () => {
    const { container, rerender } = render(<LogEntry entry={entry([card("Island")])} />);
    await waitFor(() => expect(art(container)?.querySelector("img")).not.toBeNull());
    rerender(<LogEntry entry={entry([card("")])} />);
    expect(art(container)?.querySelector("img")).toBeNull();
    rerender(<LogEntry entry={entry([card("Spirit")])} />);
    await act(async () => {});
    expect(art(container)?.querySelector("img")).toBeNull();
  });

  it("shows the token picture the engine put on the row, for a name it could not place", async () => {
    const token = { scryfall_id: "soldier-scry", preset_id: "soldier" };
    const { container } = render(<LogEntry entry={{ ...entry([card("Soldier")]), token_image_ref: token }} />);
    await waitFor(() => expect(art(container)?.querySelector("img")).toHaveAttribute("src", "Soldier-0.jpg"));
    expect(images).toHaveBeenCalledWith("Soldier", { size: "art_crop", faceIndex: 0, isToken: true, tokenImageRef: token, exactTokenImage: true });
  });

  it("names the button of a face-down card, whose row prints no name", () => {
    render(<LogEntry entry={entry([card(""), card("Island")])} onInspectObjectSticky={() => {}} />);
    expect(screen.getByRole("button", { name: "Face-down card" })).toBeInTheDocument();
    // A named card keeps its printed name.
    expect(screen.getByRole("button", { name: "Island" })).not.toHaveAttribute("aria-label");
  });

  it("keeps containment off rows with overflowing card buttons and on passive rows", async () => {
    const row = entry([card("Island")]);
    const { rerender } = render(<LogEntry entry={row} onInspectObjectSticky={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Island" })).toHaveClass("min-h-11", "-my-3");
    expect(screen.getByRole("listitem")).not.toHaveClass("[content-visibility:auto]");

    rerender(<LogEntry entry={row} />);
    expect(screen.getByRole("listitem")).toHaveClass("[content-visibility:auto]");
    await waitFor(() => expect(screen.getByRole("listitem").querySelector("img")).toBeInTheDocument());
  });

  it("asks for a back face by that face", async () => {
    const { container } = render(<LogEntry entry={entry([card("Insectile Aberration")])} />);
    await waitFor(() => expect(art(container)?.querySelector("img")).toHaveAttribute("src", "Delver // Insectile-1.jpg"));
    expect(images).toHaveBeenCalledWith("Delver // Insectile", { size: "art_crop", faceIndex: 1, faceName: "insectile aberration" });
  });

  it("keeps a plain tile and looks up no image for a name it cannot place", async () => {
    const { container } = render(<LogEntry entry={entry([card("Spirit")])} />);
    await Promise.resolve();
    expect(art(container)).toBeInTheDocument();
    expect(art(container)?.querySelector("img")).toBeNull();
    expect(images).not.toHaveBeenCalled();
  });

  it("keeps the grey tile for a nameless first card, whatever the row names next", async () => {
    const { container } = render(<LogEntry entry={entry([card(""), card("Island")])} />);
    await act(async () => {});
    expect(art(container)).not.toBeNull();
    expect(art(container)?.querySelector("img")).toBeNull();
    expect(images).not.toHaveBeenCalled();
  });

  it.each([
    ["a row hidden from players", entry([card("Island")], "HiddenInformation")],
    ["a row naming no card", entry([{ type: "Text", value: "Drew a card" }])],
  ] satisfies [string, GameLogEntry][])("draws no tile for %s", (_case, row) => {
    const { container } = render(<LogEntry entry={row} />);
    expect(art(container)).toBeNull();
    expect(images).not.toHaveBeenCalled();
  });
});

describe("joined rows", () => {
  const image: TokenImageRef = {
    preset_id: "soldier", scryfall_id: "printing", scryfall_oracle_id: "oracle", face_name: "Soldier",
  };
  const made = (seq: number, token_image_ref: TokenImageRef): GameLogEntry => ({
    ...entry([card("Soldier"), { type: "Text", value: " token is created" }]),
    seq,
    token_image_ref,
  });

  it.each([
    "preset_id", "scryfall_id", "scryfall_oracle_id", "face_name",
  ] as const)("joins equal pictures but separates a token with a different %s", (field) => {
    const runs = logRuns([made(1, image), made(2, { ...image }), made(3, { ...image, [field]: "different" })]);
    expect([...runs.values()]).toEqual([1, 1, 3]);
  });
});

describe("log turn heading", () => {
  beforeEach(() => {
    useGameStore.setState({ gameState: buildGameState() });
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Ann"], [1, "Sorin"]]) });
  });
  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ playerNames: new Map() });
  });

  it("keeps the phase the heading was merged with", () => {
    render(<LogDividerRow divider={{ seq: 1, turn: 4, phase: "DeclareAttackers", boundary: "Phase", turnSegments: [] }} />);
    expect(screen.getByText("Declare Attackers")).toBeInTheDocument();
  });

  it("calls no turn yours for a spectator", () => {
    useMultiplayerStore.setState({ isSpectator: true });
    render(<LogDividerRow divider={{ seq: 1, turn: 4, phase: "Untap", boundary: "Turn", turnSegments: [{ type: "PlayerName", value: { name: "Ann", player_id: 0 } }] }} />);
    expect(screen.getByRole("heading", { name: "Ann Turn 4" })).toBeInTheDocument();
    useMultiplayerStore.setState({ isSpectator: false });
  });

  it("names every player when people share the screen", () => {
    useGameStore.setState({ gameMode: "local", aiSeatIds: [] });
    render(<LogDividerRow divider={{ seq: 1, turn: 4, phase: "Untap", boundary: "Turn", turnSegments: [{ type: "PlayerName", value: { name: "Ann", player_id: 0 } }] }} />);
    expect(screen.getByRole("heading", { name: "Ann Turn 4" })).toBeInTheDocument();
  });

  it("names the turn representative in Two-Headed Giant even when it is the viewer", () => {
    useGameStore.setState({ gameState: buildGameState({
      seat_order: [0, 1, 2, 3],
      format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
    }) });
    render(<LogDividerRow divider={{ seq: 1, turn: 4, phase: "Untap", boundary: "Turn", turnSegments: [{ type: "PlayerName", value: { name: "Ann", player_id: 0 } }] }} />);
    expect(screen.getByRole("heading", { name: "Ann Turn 4" })).toBeInTheDocument();
  });

  it.each([
    [0, "Ann", "Your turn Turn 4"],
    [1, "Sorin", "Sorin Turn 4"],
  ] satisfies [number, string, string][])("says whose turn it is for player %i", (player_id, name, heading) => {
    render(
      <LogDividerRow
        divider={{
          seq: 1,
          turn: 4,
          phase: "Untap",
          boundary: "Turn",
          turnSegments: [{ type: "PlayerName", value: { name, player_id } }],
        }}
      />,
    );
    expect(within(screen.getByRole("listitem")).getByRole("heading", { name: heading })).toBeInTheDocument();
  });
});

describe("log player names", () => {
  beforeEach(() => {
    const names = new Map([[1, "Nahiri"]]);
    setSyntheticViewerName(names, 0);
    useMultiplayerStore.setState({ playerNames: names });
  });
  afterEach(() => {
    cleanup();
    useMultiplayerStore.setState({ playerNames: new Map() });
  });

  const named = (player_id: number): LogSegment => ({ type: "PlayerName", value: { name: `Player ${player_id + 1}`, player_id } });

  it("uses the engine name instead of the board's synthetic viewer label", () => {
    render(<LogEntry entry={entry([named(1), { type: "Text", value: " attacks " }, named(0)])} />);
    expect(screen.getByRole("listitem")).toHaveTextContent("Nahiri attacks Player 1");
  });

  it("finds a row by the name it shows", () => {
    const boardNames = useMultiplayerStore.getState().playerNames;
    expect(filterLogEntries([entry([named(1)])], { query: "nahiri", categories: null, turn: null, boardNames })).toHaveLength(1);
  });

  it("drops the turn number from a phase line only under that turn's heading", () => {
    const divider = { seq: 1, turn: 7, phase: "DeclareAttackers" as const, boundary: "Phase" as const, turnSegments: null };
    const { rerender } = render(<LogDividerRow divider={divider} />);
    expect(screen.getByRole("listitem")).toHaveTextContent("Turn 7 · Declare Attackers");
    rerender(<LogDividerRow divider={divider} headed />);
    expect(screen.getByRole("listitem").textContent).toBe("Declare Attackers");
  });
});
