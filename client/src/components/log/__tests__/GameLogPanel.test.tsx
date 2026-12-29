import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useState } from "react";
import { MemoryRouter } from "react-router";

import type { EngineSnapshot, GameLogEntry } from "../../../adapter/types.ts";
import { useAltToggle } from "../../../hooks/useAltToggle.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
  gameStateFactory,
  waitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { GameMenu } from "../../chrome/GameMenu.tsx";
import { ConcedeDialog } from "../../multiplayer/ConcedeDialog.tsx";
import { GameLogPanel } from "../GameLogPanel.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: (name: string | null) => name === "Bala Ged Sanctuary" ? [] : null,
  useCardRulings: () => [],
}));

function entry(
  seq: number,
  text: string,
  overrides: Partial<GameLogEntry> = {},
): GameLogEntry {
  return {
    seq,
    turn: 1,
    phase: "PreCombatMain",
    category: "Stack",
    segments: [{ type: "Text", value: text }],
    presentation: { importance: "Essential", tone: "Informational", boundary: "None", visibility: "Public" },
    ...overrides,
  };
}

function entriesRegion(): HTMLElement {
  return screen.getByRole("region", { name: "Game log" });
}

function GameShortcuts() {
  useKeyboardShortcuts();
  return null;
}

function LogWithPreview() {
  useAltToggle();
  return <><GameLogPanel /><GameCardPreview /></>;
}

function setScrollMetrics(
  element: HTMLElement,
  { clientHeight, scrollHeight, scrollTop }: { clientHeight: number; scrollHeight: number; scrollTop: number },
) {
  Object.defineProperties(element, {
    clientHeight: { configurable: true, value: clientHeight },
    scrollHeight: { configurable: true, value: scrollHeight },
  });
  element.scrollTop = scrollTop;
}

function setViewportWidth(width: number) {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: width,
  });
  window.dispatchEvent(new Event("resize"));
  window.dispatchEvent(new Event("log-layout-change"));
}

function snapshot(seq: number): EngineSnapshot {
  return {
    state: useGameStore.getState().gameState!,
    legalResult: buildLegalActionsResult(),
    seq,
  };
}

describe("GameLogPanel", () => {
  beforeEach(() => {
    vi.stubGlobal("matchMedia", (media: string) => ({
      media,
      matches: media === "(width < 64rem)" && window.innerWidth < 1024,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: (_type: string, listener: EventListener) => {
        window.addEventListener("log-layout-change", listener);
      },
      removeEventListener: (_type: string, listener: EventListener) => {
        window.removeEventListener("log-layout-change", listener);
      },
    }));
    setViewportWidth(1024);
    useGameStore.getState().reset();
    useGameStore.setState({
      gameState: buildGameState({ waiting_for: buildPriorityWaitingFor() }),
      logHistory: [entry(0, "Initial event")],
    });
    usePreferencesStore.setState({ logPanelLastChoice: "open", logDockSide: "right" });
    useUiStore.setState({
      logPanelOpen: true,
      flexEditMode: false,
      inspectedObjectId: null,
      previewSticky: false,
      altHeld: false,
    });
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useUiStore.setState({ logPanelOpen: false, flexEditMode: false, selectedCardIds: [] });
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("layers the drawer above stack target arcs portaled over the board", () => {
    render(<GameLogPanel />);

    const drawer = screen.getByRole("heading", { name: "Game log" }).closest("aside");
    expect(drawer).not.toBeNull();
    expect(drawer).toHaveClass("relative");
    expect(drawer!.style.zIndex).toBe(String(GAME_Z.gameLog));
  });

  it("follows appended entries only when the reader is at the bottom", () => {
    const frames: FrameRequestCallback[] = [];
    const requestFrame = vi.fn((callback: FrameRequestCallback) => frames.push(callback));
    const flushFrames = () => act(() => {
      for (const callback of frames.splice(0)) callback(0);
    });
    vi.stubGlobal("requestAnimationFrame", requestFrame);
    render(<GameLogPanel />);

    const log = entriesRegion();
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 200, scrollTop: 100 });
    fireEvent.scroll(log);
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 240, scrollTop: 100 });
    act(() => useGameStore.setState({ logHistory: [entry(0, "Initial event"), entry(1, "Latest event")] }));

    flushFrames();
    flushFrames();
    expect(log.scrollTop).toBe(240);
    expect(screen.queryByRole("button", { name: /jump to latest/i })).not.toBeInTheDocument();

    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 240, scrollTop: 24 });
    fireEvent.scroll(log);
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 280, scrollTop: 24 });
    act(() => useGameStore.setState({ logHistory: [...useGameStore.getState().logHistory, entry(2, "Unread event")] }));

    expect(log.scrollTop).toBe(24);
    const jump = screen.getByRole("button", { name: "Jump to latest (1)" });
    // The shortcut must stay reachable without scrolling past unread entries.
    expect(log).not.toContainElement(jump);
    expect(log.parentElement).not.toContainElement(jump);
    expect(jump).not.toHaveClass("absolute");
    expect(jump).toHaveClass("shrink-0");
    fireEvent.click(jump);
    expect(log.scrollTop).toBe(280);
    expect(jump).not.toBeInTheDocument();
    expect(log).toHaveFocus();
    // The follow, and one more pass for each scroll once rows have laid out.
    expect(requestFrame).toHaveBeenCalledTimes(3);
  });

  it.each([
    ["search", 260, false],
    ["pointer down", 260, true],
    ["wheel", 260, true],
    ["pointer down with the latest row already visible", 200, false],
  ] as const)("cancels a queued follow on %s", (interrupt, scrollHeight, unread) => {
    const frames = new Map<number, FrameRequestCallback>();
    let frameId = 0;
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      frames.set(++frameId, callback);
      return frameId;
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => { frames.delete(id); });
    render(<GameLogPanel />);
    if (interrupt === "search") {
      fireEvent.click(screen.getByRole("button", { name: "Search game log" }));
    }
    const log = entriesRegion();
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 200, scrollTop: 100 });
    fireEvent.scroll(log);
    setScrollMetrics(log, { clientHeight: 100, scrollHeight, scrollTop: 100 });
    act(() => useGameStore.setState({ logHistory: [entry(0, "Initial event"), entry(1, "Another event")] }));

    if (interrupt === "search") {
      fireEvent.change(screen.getByRole("searchbox"), { target: { value: "Initial" } });
    } else if (interrupt === "wheel") {
      fireEvent.wheel(log, { deltaY: -60 });
    } else {
      fireEvent.pointerDown(log);
    }
    act(() => {
      const queued = [...frames.values()];
      frames.clear();
      for (const callback of queued) callback(0);
    });

    expect(log.scrollTop).toBe(100);
    if (unread) {
      expect(screen.getByRole("button", { name: "Jump to latest (1)" })).toBeInTheDocument();
    } else {
      expect(screen.queryByRole("button", { name: /jump to latest/i })).not.toBeInTheDocument();
    }
  });

  it("keeps the unread shortcut until both scrollports reveal the latest event", () => {
    render(<GameLogPanel />);
    const log = entriesRegion();
    const body = log.parentElement!;
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 200, scrollTop: 100 });
    setScrollMetrics(body, { clientHeight: 100, scrollHeight: 200, scrollTop: 0 });
    act(() => useGameStore.setState({ logHistory: [...useGameStore.getState().logHistory, entry(1, "Unread event")] }));
    fireEvent.scroll(log);
    const jump = screen.getByRole("button", { name: "Jump to latest (1)" });
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 200, scrollTop: 0 });
    fireEvent.scroll(log);
    body.scrollTop = 100;
    fireEvent.scroll(body);
    expect(jump).toBeInTheDocument();
    log.scrollTop = 100;
    fireEvent.scroll(log);
    expect(jump).not.toBeInTheDocument();
  });

  it("tracks unread entries after the capped history rolls and clears them for a reset history", () => {
    const cappedHistory = Array.from({ length: 2000 }, (_, sequence) => entry(sequence, `Event ${sequence}`));
    useGameStore.setState({ logHistory: cappedHistory });
    render(<GameLogPanel />);

    const log = entriesRegion();
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 400, scrollTop: 0 });
    fireEvent.scroll(log);

    act(() => {
      useGameStore.setState({
        logHistory: [...cappedHistory.slice(1), entry(2000, "Capped unread event")],
      });
    });
    expect(screen.getByRole("button", { name: "Jump to latest (1)" })).toBeInTheDocument();

    act(() => useGameStore.getState().commitEngineSnapshot(snapshot(1), { logEntries: [] }));
    expect(screen.getByRole("button", { name: "Jump to latest (1)" })).toBeInTheDocument();

    act(() => {
      useGameStore.getState().commitEngineSnapshot(snapshot(2), {
        extraState: { logHistory: [], nextLogSeq: 0 },
      });
    });
    expect(screen.queryByRole("button", { name: /jump to latest/i })).not.toBeInTheDocument();
  });

  it("does not report an unread count for a trailing boundary without a rendered row", () => {
    render(<GameLogPanel />);

    const log = entriesRegion();
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 400, scrollTop: 0 });
    fireEvent.scroll(log);
    act(() => {
      useGameStore.setState({
        logHistory: [
          entry(0, "Initial event"),
          entry(1, "Phase changed", {
            category: "Turn",
            phase: "Upkeep",
            presentation: { importance: "Context", tone: "Neutral", boundary: "Phase", visibility: "Public" },
          }),
        ],
      });
    });

    expect(screen.queryByRole("button", { name: /jump to latest/i })).not.toBeInTheDocument();
  });

  it("keeps the scroll position while changing views or filters and exposes active filters", async () => {
    const user = userEvent.setup();
    useGameStore.setState({
      logHistory: [
        entry(0, "Combat event", { category: "Combat" }),
        entry(1, "Life event", { category: "Life" }),
      ],
    });
    render(<GameLogPanel />);

    const log = entriesRegion();
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 300, scrollTop: 40 });
    await user.click(screen.getByRole("button", { name: "Log options" }));
    await user.click(screen.getByRole("button", { name: "Details" }));
    await user.click(screen.getByRole("button", { name: "Life" }));
    expect(screen.getByRole("button", { name: "Life" })).toHaveAttribute("aria-pressed", "true");
    expect(log.scrollTop).toBe(40);

    await user.click(screen.getByRole("button", { name: "Search game log" }));
    await user.type(screen.getByRole("searchbox", { name: "Search game log" }), "missing");
    expect(screen.getByText("No matching events")).toBeInTheDocument();
    expect(log.scrollTop).toBe(40);

    await user.click(within(log).getByRole("button", { name: "Clear filters" }));
    expect(log).toHaveFocus();
    expect(screen.getByRole("searchbox", { name: "Search game log" })).toHaveValue("");
    await user.click(screen.getByRole("button", { name: "Log options" }));
    expect(screen.getByRole("button", { name: "Life" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "Details" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("Life event")).toBeInTheDocument();
    expect(log.scrollTop).toBe(40);
  });

  it("renders a selected Turn boundary instead of a no-match state", async () => {
    const user = userEvent.setup();
    useGameStore.setState({
      logHistory: [
        entry(0, "Turn 2", {
          turn: 2,
          phase: "Upkeep",
          category: "Turn",
          presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" },
        }),
        entry(1, "Spell cast", { turn: 2 }),
      ],
    });
    render(<GameLogPanel />);

    await user.click(screen.getByRole("button", { name: "Log options" }));
    await user.selectOptions(screen.getByRole("combobox", { name: "Filter by turn" }), "2");

    expect(screen.getByRole("heading", { name: "Turn 2" })).toBeInTheDocument();
    expect(screen.queryByText("No matching events")).not.toBeInTheDocument();
  });

  it("keeps the active seat's engine label in a coalesced timeline divider without a board override", () => {
    useGameStore.setState({
      logHistory: [
        entry(0, "", {
          turn: 2,
          phase: "Untap",
          category: "Turn",
          segments: [
            { type: "Text", value: "Turn " },
            { type: "Number", value: 2 },
            { type: "Text", value: " — " },
            { type: "PlayerName", value: { name: "Chandra", player_id: 1 } },
          ],
          presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" },
        }),
        entry(1, "", {
          turn: 2,
          phase: "DeclareAttackers",
          category: "Turn",
          presentation: { importance: "Context", tone: "Neutral", boundary: "Phase", visibility: "Public" },
        }),
        entry(2, "Balduvian Bears attacks Chandra", { turn: 2, category: "Combat" }),
      ],
    });
    render(<GameLogPanel />);

    const heading = screen.getByRole("heading", { name: "Chandra Turn 2" });
    expect(heading.closest("[data-boundary]")).toHaveAttribute("data-boundary", "Turn");
  });

  it("only drops a phase's turn number after a heading in the same game and turn", () => {
    const phase = (seq: number, game_number: number, step: GameLogEntry["phase"]) => entry(seq, "", {
      game_number, phase: step, category: "Turn",
      presentation: { importance: "Context", tone: "Neutral", boundary: "Phase", visibility: "Public" },
    });
    setGameStoreForTest({
      logHistory: [
        entry(0, "", {
          game_number: 1, category: "Turn", segments: [],
          presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" },
        }),
        phase(1, 1, "Upkeep"), entry(2, "Game one", { game_number: 1 }),
        phase(3, 2, "Draw"), entry(4, "Before heading", { game_number: 2 }),
        entry(5, "", {
          game_number: 2, category: "Turn", segments: [],
          presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" },
        }),
        entry(6, "After heading", { game_number: 2 }),
        phase(7, 2, "DeclareAttackers"), entry(8, "Attack", { game_number: 2 }),
        { ...phase(9, 2, "Upkeep"), turn: 2 }, entry(10, "Next turn", { game_number: 2, turn: 2 }),
      ],
    });
    render(<GameLogPanel />);

    expect(screen.getByText("Turn 2 · Upkeep")).toBeInTheDocument();
    expect(screen.getByText("Turn 1 · Draw")).toBeInTheDocument();
    expect(screen.getAllByRole("heading", { name: "Turn 1" })).toHaveLength(2);
    expect(screen.getByText("Declare Attackers")).toBeInTheDocument();
    expect(screen.queryByText("Turn 1 · Declare Attackers")).not.toBeInTheDocument();
  });

  it("renders typed presentation metadata and segments as a readable visual hierarchy", () => {
    useGameStore.setState({
      logHistory: [
        entry(0, "", {
          category: "Combat",
          segments: [
            { type: "PlayerName", value: { name: "Chandra", player_id: 0 } },
            { type: "Text", value: " dealt " },
            { type: "Number", value: 5 },
            { type: "Text", value: " damage to " },
            { type: "CardName", value: { object_id: 42, name: "Aetherling" } },
            { type: "Text", value: " in " },
            { type: "Zone", value: "Battlefield" },
            { type: "Text", value: " with " },
            { type: "Keyword", value: "lifelink" },
            { type: "Text", value: " for " },
            { type: "Mana", value: "{W}" },
          ],
          presentation: { importance: "Essential", tone: "Negative", boundary: "None", visibility: "Public" },
        }),
      ],
    });
    render(<GameLogPanel />);

    const cardButton = screen.getByRole("button", { name: "Aetherling" });
    const row = cardButton.closest("[data-category]");
    expect(row).toHaveAttribute("data-category", "Combat");
    expect(row).toHaveAttribute("data-tone", "Negative");
    expect(row).toHaveAttribute("data-importance", "Essential");
    expect(row).toHaveClass("text-gray-100");
    expect(row?.querySelector('[data-segment="Number"]')).toHaveClass("tabular-nums");
    expect(row?.querySelector('[data-segment="CardName"]')).toHaveClass("font-bold", "text-white");
    expect(cardButton).toHaveClass("min-h-11", "min-w-11", "-my-3");
    expect(row?.querySelector('[data-segment="PlayerName"]')).toHaveClass("font-bold");
    expect(row?.querySelector('[data-segment="Zone"]')).toHaveTextContent("Battlefield");
    expect(within(row as HTMLElement).getByRole("img", { name: "white" })).toHaveAttribute("data-segment", "Mana");
    expect(screen.getByText("Combat:")).toHaveClass("sr-only");
  });

  it("keeps timeline categories compact and reveals category labels in detailed views", async () => {
    const user = userEvent.setup();
    useGameStore.setState({
      logHistory: [entry(0, "A spell resolved", { category: "Stack" })],
    });
    render(<GameLogPanel />);

    expect(screen.getByText("Stack:")).toHaveClass("sr-only");
    expect(screen.queryByText("Stack", { selector: "span" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Log options" }));
    await user.click(screen.getByRole("button", { name: "Details" }));

    expect(screen.getByText("Stack", { selector: "span" })).not.toHaveClass("sr-only");
    expect(screen.queryByText("Stack:")).not.toBeInTheDocument();
  });

  it("renders phase dividers below turn dividers in the visual hierarchy", () => {
    useGameStore.setState({
      logHistory: [
        entry(0, "", {
          category: "Turn",
          phase: "Upkeep",
          presentation: { importance: "Context", tone: "Neutral", boundary: "Phase", visibility: "Public" },
        }),
        entry(1, "Untap resolved", { phase: "Upkeep" }),
      ],
    });
    render(<GameLogPanel />);

    const divider = screen.getByText("Turn 1 · Upkeep");
    expect(divider).toHaveAttribute("data-boundary", "Phase");
    expect(within(divider).queryByRole("heading")).not.toBeInTheDocument();
  });

  it("opens a closed panel when the game ends and can then be dismissed", () => {
    usePreferencesStore.setState({ logPanelLastChoice: "closed" });
    useUiStore.setState({ logPanelOpen: false });
    render(<GameLogPanel />);

    expect(screen.queryByRole("region", { name: "Game log panel" })).not.toBeInTheDocument();

    act(() => {
      useGameStore.setState({
        gameState: buildGameState({ waiting_for: { type: "GameOver", data: { winner: 0 } } }),
      });
    });

    expect(screen.getByRole("region", { name: "Game log panel" })).toBeInTheDocument();
    expect(useUiStore.getState().logPanelOpen).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "Close game log" }));

    expect(useUiStore.getState().logPanelOpen).toBe(false);
  });

  it("shows hidden diagnostic information only after opting in", async () => {
    const user = userEvent.setup();
    useGameStore.setState({
      logHistory: [
        entry(0, "AI draws a card", {
          presentation: { importance: "Detail", tone: "Neutral", boundary: "None", visibility: "HiddenInformation" },
        }),
      ],
    });
    render(<GameLogPanel />);

    await user.click(screen.getByRole("button", { name: "Log options" }));
    await user.click(screen.getByRole("button", { name: "Diagnostics" }));
    expect(screen.queryByText("AI draws a card")).not.toBeInTheDocument();

    await user.click(screen.getByRole("checkbox", { name: "Show hidden information" }));
    expect(screen.getByText("AI draws a card")).toBeInTheDocument();
  });

  it("stays open through outside interaction until explicitly closed", () => {
    render(<GameLogPanel />);

    const panel = screen.getByRole("region", { name: "Game log panel" });

    fireEvent.mouseDown(panel);
    expect(useUiStore.getState().logPanelOpen).toBe(true);
    fireEvent.mouseDown(document.body);
    expect(useUiStore.getState().logPanelOpen).toBe(true);
    fireEvent.keyDown(document, { key: "Escape" });
    expect(useUiStore.getState().logPanelOpen).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "Close game log" }));

    expect(useUiStore.getState().logPanelOpen).toBe(false);
  });

  it("releases its flex-layout column immediately when closed", () => {
    render(<GameLogPanel />);

    fireEvent.click(screen.getByRole("button", { name: "Close game log" }));

    expect(screen.queryByRole("region", { name: "Game log panel" })).not.toBeInTheDocument();
  });

  it("seeds the panel open on desktop from the shipped default", () => {
    // Driven from the store's REAL default rather than a literal "open": with a
    // literal this test would pass against the pre-change seed effect too and so
    // would prove nothing about the shipped default. This way it goes red if the
    // default ever flips back to "closed".
    usePreferencesStore.setState({
      logPanelLastChoice: usePreferencesStore.getInitialState().logPanelLastChoice,
    });
    useUiStore.setState({ logPanelOpen: false });

    render(<GameLogPanel />);

    expect(screen.getByRole("region", { name: "Game log panel" })).toBeInTheDocument();
    expect(useUiStore.getState().logPanelOpen).toBe(true);
  });

  it("honours the desktop open choice even when the CSS breakpoint stacks the log", () => {
    vi.stubGlobal("matchMedia", (media: string) => ({
      media, matches: media === "(width < 64rem)", addEventListener: vi.fn(), removeEventListener: vi.fn(),
    }));
    useUiStore.setState({ logPanelOpen: false });
    render(<GameLogPanel />);
    expect(screen.getByRole("button", { name: "Timeline" })).toBeInTheDocument();
  });

  it("never seeds the panel open on a mobile viewport", () => {
    setViewportWidth(800);
    usePreferencesStore.setState({ logPanelLastChoice: "open" });
    useUiStore.setState({ logPanelOpen: false });

    render(<GameLogPanel />);

    expect(screen.queryByRole("region", { name: "Game log panel" })).not.toBeInTheDocument();
    expect(useUiStore.getState().logPanelOpen).toBe(false);
  });

  it("a stale open panel from a previous game does not survive into the next", () => {
    // Exactly the state a previous game's game-over reveal leaves behind: the
    // non-persisted uiStore still says open while the user's remembered choice
    // is closed. The seed is authoritative, so it must close the panel.
    usePreferencesStore.setState({ logPanelLastChoice: "closed" });
    useUiStore.setState({ logPanelOpen: true });

    render(<GameLogPanel />);

    expect(useUiStore.getState().logPanelOpen).toBe(false);
  });

  it("re-applies the remembered choice on a rematch without remounting", () => {
    usePreferencesStore.setState({ logPanelLastChoice: "closed" });
    useUiStore.setState({ logPanelOpen: false });

    render(<GameLogPanel />);

    // Stand in for the game-over reveal, which opens the panel without the user.
    act(() => useUiStore.getState().setLogPanelOpen(true));
    expect(useUiStore.getState().logPanelOpen).toBe(true);

    // A rematch starts a new session in place — the panel never unmounts.
    act(() => {
      useGameStore.setState({
        gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1,
      });
    });

    expect(useUiStore.getState().logPanelOpen).toBe(false);
  });

  it("keeps a log opened on a narrow screen while the game was still loading", () => {
    setViewportWidth(900);
    useGameStore.setState({ gameState: null });
    useUiStore.setState({ logPanelOpen: false });
    render(<GameLogPanel />);

    act(() => useUiStore.getState().setLogPanelOpenByUser(true));
    // The loaded game installs its state and its session together.
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({ waiting_for: buildPriorityWaitingFor() }),
        gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1,
      });
    });

    expect(screen.getByRole("region", { name: "Game log panel" })).toBeInTheDocument();
  });

  it("re-applies the remembered choice when a finished game is cleared for the next one", () => {
    setViewportWidth(900);
    render(<GameLogPanel />);
    act(() => useUiStore.getState().setLogPanelOpen(true));

    act(() => {
      useGameStore.setState({
        gameState: null,
        gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1,
      });
    });

    expect(useUiStore.getState().logPanelOpen).toBe(false);
  });

  it("does not remember the game-over reveal as a user choice", () => {
    usePreferencesStore.setState({ logPanelLastChoice: "closed" });
    useUiStore.setState({ logPanelOpen: false });

    render(<GameLogPanel />);

    act(() => {
      useGameStore.setState({
        gameState: buildGameState({ waiting_for: { type: "GameOver", data: { winner: 0 } } }),
      });
    });

    expect(useUiStore.getState().logPanelOpen).toBe(true);
    expect(usePreferencesStore.getState().logPanelLastChoice).toBe("closed");
  });

  it.each([false, true])("closes Log options when results arrive (final board available: %s)", (hasFinalBoard) => {
    render(<GameLogPanel />);
    fireEvent.click(screen.getByRole("button", { name: "Log options" }));
    expect(within(screen.getByRole("region", { name: "Game log panel" })).getByRole("dialog", { name: "Log options" })).toHaveFocus();

    setGameStoreForTest({
      gameState: hasFinalBoard ? gameStateFactory.gameOver(0).build() : gameStateFactory.priority().build(),
      waitingFor: waitingForFactory.gameOver(0).build(),
    });

    expect(screen.queryByRole("dialog", { name: "Log options" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Log options" })).not.toHaveFocus();
  });

  it("remembers the closed choice when the header close button is clicked", () => {
    render(<GameLogPanel />);

    fireEvent.click(screen.getByRole("button", { name: "Close game log" }));

    expect(useUiStore.getState().logPanelOpen).toBe(false);
    expect(usePreferencesStore.getState().logPanelLastChoice).toBe("closed");
  });

  it("renders as an in-flow desktop column instead of a fixed drawer", () => {
    render(<GameLogPanel />);

    const panel = screen.getByRole("region", { name: "Game log panel" });
    expect(panel).toHaveClass("w-full", "lg:h-full", "lg:w-80", "lg:border-l");
    expect(panel).not.toHaveClass("fixed", "left-0", "right-0", "z-[60]");
    expect(screen.queryByRole("button", { name: /dock game log/i })).not.toBeInTheDocument();
  });

  it("uses a separate bottom row on narrow screens", () => {
    setViewportWidth(390);
    usePreferencesStore.setState({ logDockSide: "left" });

    render(<GameLogPanel />);
    // The session seed closes the panel on this mobile viewport. AnimatePresence
    // would keep the exiting node queryable, so asserting on it would be green by
    // accident; reopen explicitly so the assertions read a settled panel.
    act(() => {
      useUiStore.getState().setLogPanelOpen(true);
    });

    const panel = screen.getByRole("region", { name: "Game log panel" });
    expect(panel).toHaveClass("h-[min(50dvh,28rem)]", "w-full", "border-t");
    expect(panel).not.toHaveClass("fixed", "right-0", "left-0");
    expect(within(panel).getByRole("group", { name: "Log view" })).toContainElement(screen.getByRole("button", { name: "Timeline" }));
    expect(within(panel).getByText("Initial event")).toBeInTheDocument();
    fireEvent.click(within(panel).getByRole("button", { name: "Filters (0)" }));
    expect(within(panel).getByRole("searchbox")).toBeVisible();
  });

  it("opens a sticky preview when a card-name link is clicked", () => {
    useGameStore.setState({
      logHistory: [
        entry(0, "", {
          segments: [{ type: "CardName", value: { object_id: 42, name: "Pithing Needle" } }],
        }),
      ],
    });
    render(<GameLogPanel />);

    fireEvent.click(screen.getByRole("button", { name: "Pithing Needle" }));

    expect(useUiStore.getState()).toMatchObject({
      inspectedObjectId: 42,
      inspectedCardName: "Pithing Needle",
      previewSticky: true,
    });
  });

  describe("a name whose card has changed since", () => {
    const BEARS = { id: 42, name: "Grizzly Bears", power: 2, toughness: 2 };
    function openName(name: string, object: Parameters<typeof buildGameObject>[0]) {
      useGameStore.setState({
        gameState: buildGameState({ objects: buildObjectMap(buildGameObject(object)) }),
        logHistory: [entry(0, "", { segments: [{ type: "CardName", value: { object_id: 42, name } }] })],
      });
      render(<><GameLogPanel /><GameCardPreview /></>);
      fireEvent.click(screen.getByRole("button", { name: name || "Inspect card" }));
    }

    it.each([
      ["lies face down on the battlefield", { ...BEARS, name: "Manifest", zone: "Battlefield", face_down: true, display_visible_to_viewer: false }],
      ["lies face down and only the viewer may look at it", { ...BEARS, zone: "Battlefield", face_down: true, display_visible_to_viewer: true }],
      ["is in a library", { ...BEARS, name: "Hidden Card", zone: "Library" }],
      ["is a copy of another card now", { ...BEARS, name: "Serra Angel", zone: "Battlefield" }],
    ] satisfies [string, Parameters<typeof buildGameObject>[0]][])("opens the named card when its object %s", (_, object) => {
      openName("Grizzly Bears", object);
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: null, inspectedCardName: "Grizzly Bears", previewSticky: true });
      const preview = document.querySelector<HTMLElement>("[data-card-preview]")!;
      expect(within(preview).getByRole("img", { name: "Grizzly Bears" })).toBeInTheDocument();
      expect(within(preview).getAllByRole("img")).toHaveLength(1);
    });

    it("goes on showing the named card when its object is hidden or turned face down under the open preview", () => {
      openName("Grizzly Bears", { ...BEARS, zone: "Battlefield" });
      const shown = () => within(document.querySelector<HTMLElement>("[data-card-preview]")!).getAllByRole("img").map((image) => image.getAttribute("alt"));
      expect(shown()).toEqual(["Grizzly Bears"]);
      for (const object of [
        { ...BEARS, name: "Hidden Card", zone: "Library" },
        { ...BEARS, name: "Manifest", zone: "Battlefield", face_down: true, display_visible_to_viewer: false },
      ] as const) {
        act(() => useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(buildGameObject(object)) }) }));
        expect(shown()).toEqual(["Grizzly Bears"]);
      }
    });

    it("opens the object while it is still that card in the open", () => {
      openName("Grizzly Bears", { ...BEARS, zone: "Battlefield" });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, inspectedCardName: "Grizzly Bears", previewSticky: true });
    });

    it("opens the face-down object itself for an entry that had no name to give", () => {
      openName("", { ...BEARS, name: "", zone: "Battlefield", face_down: true, display_visible_to_viewer: false });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, inspectedCardName: null, previewSticky: true });
      expect(document.querySelector("[data-card-preview]")).toBeInTheDocument();
    });

    it("keeps the object and its Flip control for a transformed card's earlier name", () => {
      const { land } = renderDoubleFacedLogCard("Bala Ged Recovery");
      fireEvent.click(screen.getByRole("button", { name: "Bala Ged Recovery" }));
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: land.id, inspectedCardName: "Bala Ged Recovery" });
      const preview = document.querySelector<HTMLElement>("[data-card-preview]")!;
      expect(within(preview).getByRole("img", { name: land.name })).toBeInTheDocument();
    });
  });

  function renderDoubleFacedLogCard(loggedName = "Bala Ged Sanctuary") {
    setViewportWidth(1440);
    usePreferencesStore.setState({ cardPreviewMode: "follow", showCardPreviewFooter: true });
    const land = buildGameObject({
      id: 42,
      name: "Bala Ged Sanctuary",
      zone: "Battlefield",
      tapped: true,
      transformed: true,
      card_types: { supertypes: [], core_types: ["Land"], subtypes: [] },
      printed_ref: { oracle_id: "bala-ged", face_name: "Bala Ged Sanctuary" },
      back_face: {
        name: "Bala Ged Recovery",
        power: null,
        toughness: null,
        card_types: { supertypes: [], core_types: ["Sorcery"], subtypes: [] },
        mana_cost: { type: "Cost", shards: ["Green"], generic: 2 },
        keywords: [],
        abilities: [],
        color: ["Green"],
        printed_ref: { oracle_id: "bala-ged", face_name: "Bala Ged Recovery" },
      },
    });
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(land), battlefield: [land.id] }),
      logHistory: [entry(0, "", {
        category: "Zone",
        segments: [
          { type: "PlayerName", value: { player_id: 0, name: "Player 1" } },
          { type: "Text", value: " plays " },
          { type: "CardName", value: { object_id: land.id, name: loggedName } },
        ],
      })],
    });
    render(<LogWithPreview />);

    return { land, link: screen.getByRole("button", { name: loggedName }) };
  }

  it("reveals Flip for a touch on a log card during a refusal", () => {
    const { link } = renderDoubleFacedLogCard();
    const touch = { pointerId: 1, pointerType: "touch" };
    act(() => useUiStore.getState().suppressCardReturnPreview("return"));
    try {
      fireEvent.pointerDown(link, touch);
      fireEvent.pointerUp(link, touch);
      fireEvent(link, new PointerEvent("click", { bubbles: true, detail: 1, pointerType: "mouse" }));
      expect(document.querySelector("[data-card-preview]")).toBeNull();
    } finally {
      act(() => useUiStore.getState().releaseCardReturnPreview("return"));
    }
    expect(screen.getByRole("button", { name: /Flip/ })).toBeInTheDocument();
  });

  it.each(["mouse", "keyboard"])("keeps a desktop log preview non-blocking after %s activation", async (input) => {
    const user = userEvent.setup();
    const { land, link } = renderDoubleFacedLogCard();
    if (input === "keyboard") {
      // An unconsumed finger lift must not supply the native button's Enter click.
      const touch = { pointerId: 1, pointerType: "touch" };
      fireEvent.pointerDown(link, touch);
      fireEvent.pointerUp(link, touch);
      act(() => link.focus());
      await user.keyboard("{Enter}");
    } else {
      await user.click(link);
    }

    const preview = (await screen.findByRole("img", { name: land.name })).closest<HTMLElement>("[data-card-preview]")!;
    expect(useUiStore.getState().previewInput).toBe("other");
    // jsdom doesn't hit-test the viewport. Check the surface's pointer-event
    // contract, then exercise the permitted click through the dismiss listener.
    expect(preview).toHaveClass("pointer-events-none");
    expect(within(preview).getByText("Land")).toBeInTheDocument();
    expect(link).toHaveFocus();
    await user.keyboard("{Control>}");
    expect(within(preview).getByRole("img", { name: "Bala Ged Recovery" })).toBeInTheDocument();
    await user.keyboard("{/Control}{Alt}");
    expect(within(preview).getByText("Engine Parse")).toBeInTheDocument();
    await user.keyboard("{Alt}");
    expect(within(preview).getByRole("img", { name: land.name })).toBeInTheDocument();

    const closeLog = screen.getByRole("button", { name: "Close game log" });
    act(() => closeLog.focus());
    await user.keyboard("{Control>}");
    expect(within(preview).getByRole("img", { name: "Bala Ged Recovery" })).toBeInTheDocument();
    await user.keyboard("{/Control}{Alt}");
    expect(within(preview).getByText("Engine Parse")).toBeInTheDocument();
    await user.keyboard("{Alt}");
    expect(within(preview).getByRole("img", { name: land.name })).toBeInTheDocument();
    vi.spyOn(preview, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 100, 300, 420));
    const hitTest = vi.spyOn(document, "elementFromPoint").mockReturnValue(closeLog);
    await user.pointer({ keys: "[MouseLeft]", target: closeLog, coords: { clientX: 1300, clientY: 30 } });
    await waitFor(() => expect(useUiStore.getState().inspectedObjectId).toBeNull());
    expect(hitTest).toHaveBeenCalledWith(1300, 30);
    expect(useUiStore.getState().logPanelOpen).toBe(false);
  });

  it("renders, finds and copies the online name You verbatim with translated context", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const names = useMultiplayerStore.getState().playerNames;
    useMultiplayerStore.setState({ playerNames: new Map([[0, "You"]]) });
    useGameStore.setState({ gameMode: "online", logHistory: [entry(0, "", { segments: [
      { type: "PlayerName", value: { player_id: 0, name: "Engine name" } },
      { type: "Text", value: " copies " },
      { type: "CardName", value: { object_id: 77, name: "Legitimate Businessperson" } },
    ], token_image_ref: { scryfall_id: "goblin", preset_id: "goblin" } })] });
    try {
      render(<GameLogPanel />);
      expect(screen.getByText("You")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Search game log" }));
      await user.keyboard("You");
      expect(screen.getByText("You")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Log options" }));
      await user.click(screen.getByRole("button", { name: "Copy 1 filtered log entry" }));

      expect(writeText).toHaveBeenCalledWith("Turn 1 · Main Phase 1 · Stack: You copies Legitimate Businessperson");
      expect(await screen.findByText("Log copied to clipboard")).toBeInTheDocument();
    } finally {
      useMultiplayerStore.setState({ playerNames: names });
    }
  });

  it.each([
    ["engine fallback with direction controls and breaks", undefined, "Engine name", "Opp 2"],
    ["valid board override", "Chandra", "Chandra", "Engine name"],
    ["short override with direction controls and breaks", "\u202eCha\r\n\u2028\u2029ndra\u202c", "Chandra", "Engine name"],
    ["long board override", `${"W".repeat(63)}\u202e\u202cHidden`, `${"W".repeat(63)}…`, "Hidden"],
    ["invisible board override", "\u200b\u202e\u202c", "Opp 2", "Engine name"],
  ] as const)("uses one name in rows, headings, search and copy with %s", async (_case, raw, shown, hidden) => {
    const user = userEvent.setup();
    const writeText = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
    const names = useMultiplayerStore.getState().playerNames;
    const actor = { type: "PlayerName", value: { player_id: 1, name: "\u2067En\v\f\u0085gine\r\n\u2028\u2029 name\u2069" } } as const;
    useMultiplayerStore.setState({ playerNames: raw === undefined ? new Map() : new Map([[1, raw]]) });
    useGameStore.setState({ gameMode: raw === undefined ? "local" : "online", logHistory: [
      entry(0, "", {
        phase: "Untap", category: "Turn", segments: [actor],
        presentation: { importance: "Context", tone: "Neutral", boundary: "Turn", visibility: "Public" },
      }),
      entry(1, "", { segments: [actor, { type: "Text", value: " casts a spell" }] }),
    ] });
    try {
      render(<GameLogPanel />);
      const heading = screen.getByRole("heading", { name: `${shown} Turn 1` });
      expect(within(heading).getByText(shown, { selector: "bdi" })).toHaveTextContent(shown);
      const row = screen.getByText("casts a spell").closest<HTMLElement>('[role="listitem"]')!;
      expect(within(row).getByText(shown, { selector: "bdi" })).toHaveTextContent(shown);
      expect(row).toHaveTextContent(`${shown} casts a spell`);

      await user.click(screen.getByRole("button", { name: "Search game log" }));
      const search = screen.getByRole("searchbox");
      fireEvent.change(search, { target: { value: hidden } });
      expect(screen.getByText("No matching events")).toBeInTheDocument();
      fireEvent.change(search, { target: { value: `${shown} casts` } });
      expect(screen.getByText("casts a spell")).toBeInTheDocument();

      await user.click(screen.getByRole("button", { name: "Log options" }));
      await user.click(screen.getByRole("button", { name: "Copy 2 filtered log entries" }));
      expect(writeText).toHaveBeenCalledWith(
        `Turn 1 · Untap · Turn: ${shown}\nTurn 1 · Main Phase 1 · Stack: ${shown} casts a spell`,
      );
      expect(await screen.findByText("Log copied to clipboard")).toBeInTheDocument();
    } finally {
      useMultiplayerStore.setState({ playerNames: names });
    }
  });

  it("passes shortcuts from Log options buttons but keeps select keys and Escape local", async () => {
    const user = userEvent.setup();
    const keys: string[] = [];
    render(<div onKeyDown={(event) => keys.push(event.key)}><GameLogPanel /></div>);
    const trigger = screen.getByRole("button", { name: "Log options" });
    await user.click(trigger);
    await user.click(screen.getByRole("button", { name: "Details" }));
    await user.keyboard("zf");
    expect(keys).toEqual(["z", "f"]);
    await user.click(screen.getByRole("combobox"));
    await user.keyboard("z{Escape}");
    expect(keys).toEqual(["z", "f"]);
    expect(trigger).toHaveFocus();
  });

  it("keeps search and filters behind the header until asked for", async () => {
    const user = userEvent.setup();
    render(<GameLogPanel />);

    expect(screen.queryByRole("searchbox")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Details" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Search game log" }));
    expect(screen.getByRole("searchbox", { name: "Search game log" })).toHaveFocus();
    await user.keyboard("nothing");
    expect(screen.getByText("Filtered")).toBeInTheDocument();

    // Closing search by its button clears it.
    await user.click(screen.getByRole("button", { name: "Search game log" }));
    expect(screen.queryByRole("searchbox")).not.toBeInTheDocument();
    expect(screen.queryByText("Filtered")).not.toBeInTheDocument();
    expect(screen.getByText("Initial event")).toBeInTheDocument();
  });

  it.each(["desktop", "mobile"])("does not count spaces as a filter on %s", (layout) => {
    const mobile = layout === "mobile";
    if (mobile) setViewportWidth(390);
    render(<GameLogPanel />);
    if (mobile) act(() => useUiStore.getState().setLogPanelOpen(true));

    const searchToggle = screen.getByRole("button", {
      name: mobile ? "Filters (0)" : "Search game log",
    });
    fireEvent.click(searchToggle);
    const search = screen.getByRole("searchbox", { name: "Search game log" });
    fireEvent.change(search, { target: { value: "   " } });

    expect(search).toHaveValue("   ");
    expect(within(entriesRegion()).getByText("Initial event")).toBeInTheDocument();
    if (mobile) {
      expect(searchToggle).toHaveTextContent("Filters (0)");
    } else {
      expect(screen.queryByText("Filtered")).not.toBeInTheDocument();
      expect(searchToggle.querySelector("[data-log-dot]")).toBeNull();
    }
  });

  it.each(["{Enter}", "{Escape}"])("keeps %s on a game-menu confirmation with the log open", async (key) => {
    const user = userEvent.setup();
    const concede = vi.fn();
    const cancel = vi.fn();
    function Table() {
      const [confirm, setConfirm] = useState(false);
      return (
        <MemoryRouter>
          <GameShortcuts />
          <GameLogPanel />
          <GameMenu gameId="game" isAiMode={false} isOnlineMode showAiHand={false} logPanelOpen
            onToggleAiHand={() => {}} onToggleGameLog={() => {}} onSettingsClick={() => {}} onHelpClick={() => {}}
            onConcede={() => setConfirm(true)} />
          <ConcedeDialog isOpen={confirm} gameAction={{ kind: "game", consequence: "ordinary-game", onConfirm: concede }} onCancel={() => { cancel(); setConfirm(false); }} />
        </MemoryRouter>
      );
    }
    useUiStore.setState({ selectedCardIds: [42] });
    render(<Table />);
    await user.click(screen.getByRole("button", { name: "Game menu" }));
    await user.click(screen.getByRole("button", { name: "Concede" }));
    const confirmation = screen.getByRole("alertdialog");
    const cancelButton = within(confirmation).getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(cancelButton).toHaveFocus());

    await user.keyboard(key);

    expect(cancel).toHaveBeenCalledTimes(1);
    expect(concede).not.toHaveBeenCalled();
    expect(useUiStore.getState().selectedCardIds).toEqual([42]);
    expect(screen.getByRole("region", { name: "Game log panel" })).toBeInTheDocument();
  });

  it("does not take focus when a log closed with search open is reopened", async () => {
    const user = userEvent.setup();
    render(<GameLogPanel />);
    await user.click(screen.getByRole("button", { name: "Search game log" }));
    await user.click(screen.getByRole("button", { name: "Close game log" }));
    act(() => useUiStore.getState().setLogPanelOpen(true));

    expect(screen.getByRole("searchbox")).not.toHaveFocus();
  });

  it("starts the next game unfiltered, and keeps the reader's choices through a recovery", async () => {
    const user = userEvent.setup();
    useGameStore.setState({ gameId: "first" });
    render(<GameLogPanel />);
    await user.click(screen.getByRole("button", { name: "Search game log" }));
    await user.keyboard("Initial");

    act(() => useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 }));
    act(() => useUiStore.getState().setLogPanelOpen(true));
    expect(screen.getByRole("searchbox")).toHaveValue("Initial");

    act(() => useGameStore.setState({ gameState: { ...useGameStore.getState().gameState!, game_number: 2 } }));
    expect(screen.queryByRole("searchbox")).not.toBeInTheDocument();
    expect(screen.queryByText("Filtered")).not.toBeInTheDocument();
  });

  it("says when a category from the menu is narrowing the log", async () => {
    const user = userEvent.setup();
    render(<GameLogPanel />);
    await user.click(screen.getByRole("button", { name: "Log options" }));
    await user.click(screen.getByRole("button", { name: "Life" }));
    expect(screen.getByText("Filtered")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Log options" }).querySelector("[data-log-dot]")).not.toBeNull();

    // The line's Clear, above the list's own.
    await user.click(screen.getAllByRole("button", { name: "Clear filters" })[0]!);
    expect(screen.queryByText("Filtered")).not.toBeInTheDocument();
    expect(entriesRegion()).toHaveFocus();
  });

  it("keeps the importance hierarchy on text-only events", () => {
    useGameStore.setState({ logHistory: [
      entry(0, "Main event"),
      entry(1, "Context event", {
        presentation: { importance: "Context", tone: "Neutral", boundary: "None", visibility: "Public" },
      }),
    ] });
    render(<GameLogPanel />);

    expect(screen.getByText("Main event").closest("[role=listitem]")).toHaveClass("text-gray-100");
    expect(screen.getByText("Context event").closest("[role=listitem]")).toHaveClass("text-gray-200");
  });

  it("lights the newest row, and not an older one that a search leaves last", async () => {
    useGameStore.setState({ logHistory: [entry(0, "Older play"), entry(1, "Newest play")] });
    const user = userEvent.setup();
    render(<GameLogPanel />);

    const row = (text: string) => screen.getByText(text).closest("[role=listitem]")!;
    expect(row("Newest play")).toHaveAttribute("data-newest");
    expect(row("Older play")).not.toHaveAttribute("data-newest");

    await user.click(screen.getByRole("button", { name: "Search game log" }));
    await user.type(screen.getByRole("searchbox"), "Older");
    expect(row("Older play")).not.toHaveAttribute("data-newest");
  });

  it("finds the latest event in an ES2020 runtime with a trailing boundary", () => {
    const history = [entry(0, "Latest play"), entry(1, "Hidden boundary", {
      category: "Turn",
      presentation: { importance: "Context", tone: "Neutral", boundary: "Phase", visibility: "Public" },
    })];
    const findLast = Object.getOwnPropertyDescriptor(Array.prototype, "findLast");
    Object.defineProperty(Array.prototype, "findLast", { configurable: true, value: undefined });
    try {
      useGameStore.setState({ logHistory: history });
      render(<GameLogPanel />);
      expect(screen.getByText("Latest play").closest("[role=listitem]")).toHaveAttribute("data-newest");
    } finally {
      if (findLast) Object.defineProperty(Array.prototype, "findLast", findLast);
      else Reflect.deleteProperty(Array.prototype, "findLast");
    }
  });

  const rowTexts = () => screen.getAllByRole("listitem").map((row) => row.textContent);
  const damage = (seq: number, objectId: number, to: string): GameLogEntry => entry(seq, "", {
    segments: [
      { type: "CardName", value: { object_id: objectId, name: "Goblin" } },
      { type: "Text", value: " deals " },
      { type: "Number", value: 1 },
      { type: "Text", value: ` damage to ${to}` },
    ],
  });
  const tapped = (seq: number, objectId: number): GameLogEntry => entry(seq, "", {
    segments: [
      { type: "CardName", value: { object_id: objectId, name: "Goblin" } },
      { type: "Text", value: " becomes tapped" },
    ],
  });

  it("joins identical neighbouring rows in the Timeline and keeps every row in Details", async () => {
    setGameStoreForTest({ logHistory: [damage(0, 7, "Jace"), damage(1, 7, "Jace"), damage(2, 7, "Jace")] });
    const user = userEvent.setup();
    render(<GameLogPanel />);

    expect(rowTexts()).toHaveLength(1);
    expect(screen.getByRole("listitem")).toHaveTextContent("×3");
    expect(screen.getByText("3 times")).toHaveClass("sr-only");
    expect(screen.getByRole("listitem")).toHaveAttribute("data-newest");

    await user.click(screen.getByRole("button", { name: "Log options" }));
    await user.click(screen.getByRole("button", { name: "Details" }));
    expect(rowTexts()).toHaveLength(3);
  });

  it("does not join different targets, different objects or rows with something between them", () => {
    useGameStore.setState({
      logHistory: [
        damage(0, 7, "Jace"), damage(1, 8, "Jace"), damage(2, 8, "Sorin"),
        tapped(3, 7), tapped(4, 8),
        entry(5, "Draw"), entry(6, "Something else"), entry(7, "Draw"),
        entry(8, "Gain", { turn: 1 }), entry(9, "Gain", { turn: 2 }),
      ],
    });
    render(<GameLogPanel />);

    expect(rowTexts()).toHaveLength(10);
    expect(screen.queryByText(/×/)).not.toBeInTheDocument();
  });

  it("does not bring rows together that a search separates from what stood between them", async () => {
    useGameStore.setState({ logHistory: [entry(0, "Draw"), entry(1, "Something else"), entry(2, "Draw")] });
    const user = userEvent.setup();
    render(<GameLogPanel />);

    await user.click(screen.getByRole("button", { name: "Search game log" }));
    await user.type(screen.getByRole("searchbox"), "Draw");
    expect(rowTexts()).toHaveLength(2);
  });

  it("keeps the search through sideboarding and drops it when the next game starts", async () => {
    const user = userEvent.setup();
    render(<GameLogPanel />);
    const match = (game_number: number, match_phase: "InGame" | "BetweenGames") =>
      act(() => useGameStore.setState({ gameState: { ...useGameStore.getState().gameState!, game_number, match_phase } }));

    await user.click(screen.getByRole("button", { name: "Search game log" }));
    await user.type(screen.getByRole("searchbox"), "Initial");
    match(2, "BetweenGames");
    expect(screen.getByRole("searchbox")).toHaveValue("Initial");
    match(2, "InGame");
    expect(screen.queryByRole("searchbox")).not.toBeInTheDocument();
  });
});
