import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameLogEntry, LogSegment, TokenImageRef } from "../../../adapter/types.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildFormatConfig, buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { LogDividerRow } from "../LogDividerRow.tsx";
import { LogEntry } from "../LogEntry.tsx";
import { logRuns } from "../../../viewmodel/logFormatting.ts";
import { filterLogEntries } from "../../../viewmodel/logSearch.ts";
import { setSyntheticViewerName } from "../../../viewmodel/playerNames.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((name: string) => ({
    src: name === "Lightning Bolt" ? "/bolt-crop.jpg" : null,
    isLoading: name === "Loading",
  })),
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
  afterEach(cleanup);

  it("shows a decorative crop of the first card the sentence names", () => {
    const { container } = render(<LogEntry entry={entry([card("Lightning Bolt"), card("Island")])} />);
    expect(art(container)).toHaveAttribute("src", "/bolt-crop.jpg");
    expect(art(container)).toHaveAttribute("alt", "");
  });

  it("reserves the same crop box while the picture loads", () => {
    const { container, rerender } = render(<LogEntry entry={entry([card("Loading")])} />);
    const box = art(container);
    expect(box).toHaveClass("h-9", "w-11", "shrink-0");
    expect(box).not.toHaveAttribute("src");
    rerender(<LogEntry entry={entry([card("Lightning Bolt")])} />);
    expect(art(container)).toBe(box);
    expect(box).toHaveAttribute("src", "/bolt-crop.jpg");
  });

  it("keeps the row without a crop when the first card has no image", () => {
    const { container } = render(<LogEntry entry={entry([card("Island"), card("Lightning Bolt")])} />);
    expect(screen.getByRole("listitem")).toHaveTextContent("Island");
    expect(art(container)).toBeNull();
  });

  it("does not substitute a printed card's crop for a token reference", () => {
    const row = {
      ...entry([card("Lightning Bolt")]),
      token_image_ref: { scryfall_id: "token-printing", preset_id: "token" },
    };
    const { container } = render(<LogEntry entry={row} />);
    expect(screen.getByRole("listitem")).toHaveTextContent("Lightning Bolt");
    expect(art(container)).toBeNull();
  });

  it("labels an unnamed reference without assuming the card is face down", () => {
    const { container } = render(<LogEntry entry={entry([card(""), card("Lightning Bolt")])} onInspectObjectSticky={() => {}} />);
    expect(screen.getByRole("button", { name: "Inspect card" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Lightning Bolt" })).not.toHaveAttribute("aria-label");
    expect(art(container)).toBeNull();
  });

  it("keeps containment off rows with overflowing card buttons and on passive rows", () => {
    const row = entry([card("Lightning Bolt")]);
    const { rerender } = render(<LogEntry entry={row} onInspectObjectSticky={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Lightning Bolt" })).toHaveClass("min-h-11", "-my-3");
    expect(screen.getByRole("listitem")).not.toHaveClass("[content-visibility:auto]");

    rerender(<LogEntry entry={row} />);
    expect(screen.getByRole("listitem")).toHaveClass("[content-visibility:auto]");
    expect(screen.getByRole("listitem").querySelector("img")).toBeInTheDocument();
  });

  it.each([
    ["a row hidden from players", entry([card("Lightning Bolt")], "HiddenInformation")],
    ["a row naming no card", entry([{ type: "Text", value: "Drew a card" }])],
  ] satisfies [string, GameLogEntry][])("draws no crop for %s", (_case, row) => {
    vi.mocked(useCardImage).mockClear();
    const { container } = render(<LogEntry entry={row} />);
    expect(useCardImage).not.toHaveBeenCalled();
    expect(art(container)).toBeNull();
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
