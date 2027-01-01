import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineSnapshot, GameLogEntry } from "../../../adapter/types.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { GameLogPanel } from "../GameLogPanel.tsx";

const { dispatchActionMock } = vi.hoisted(() => ({ dispatchActionMock: vi.fn() }));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  return { ...actual, dispatchAction: dispatchActionMock };
});

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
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
  return screen.getByRole("region", { name: "Game Log" });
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
    });
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useUiStore.setState({ logPanelOpen: false, flexEditMode: false });
    vi.restoreAllMocks();
  });

  it("layers the drawer above stack target arcs portaled over the board", () => {
    render(<GameLogPanel />);

    const drawer = screen.getByRole("heading", { name: "Game Log" }).closest("aside");
    expect(drawer).not.toBeNull();
    expect(drawer).toHaveClass("relative");
    expect(drawer!.style.zIndex).toBe(String(GAME_Z.gameLog));
  });

  it("follows appended entries only when the reader is at the bottom", () => {
    const requestFrame = vi.fn((callback: FrameRequestCallback) => {
      callback(0);
      return 1;
    });
    vi.stubGlobal("requestAnimationFrame", requestFrame);
    render(<GameLogPanel />);

    const log = entriesRegion();
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 200, scrollTop: 100 });
    fireEvent.scroll(log);
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 240, scrollTop: 100 });
    act(() => useGameStore.setState({ logHistory: [entry(0, "Initial event"), entry(1, "Latest event")] }));

    expect(log.scrollTop).toBe(240);
    expect(screen.queryByRole("button", { name: /jump to latest/i })).not.toBeInTheDocument();

    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 240, scrollTop: 24 });
    fireEvent.scroll(log);
    setScrollMetrics(log, { clientHeight: 100, scrollHeight: 280, scrollTop: 24 });
    act(() => useGameStore.setState({ logHistory: [...useGameStore.getState().logHistory, entry(2, "Unread event")] }));

    expect(log.scrollTop).toBe(24);
    const jump = screen.getByRole("button", { name: "Jump to latest (1)" });
    // The shortcut must stay reachable without scrolling past unread entries.
    expect(screen.getByRole("group", { name: "Log view" })).toContainElement(jump);
    fireEvent.click(jump);
    expect(log.scrollTop).toBe(280);
    expect(jump).not.toBeInTheDocument();
    expect(requestFrame).toHaveBeenCalledOnce();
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
    await user.click(screen.getByRole("button", { name: "Details" }));
    await user.click(screen.getByRole("button", { name: "Filters (0)" }));
    await user.click(screen.getByRole("button", { name: "Life" }));
    expect(screen.getByRole("button", { name: "Life" })).toHaveAttribute("aria-pressed", "true");
    expect(log.scrollTop).toBe(40);

    await user.type(screen.getByRole("searchbox", { name: "Search game log" }), "missing");
    expect(screen.getByText("No matching events")).toBeInTheDocument();
    expect(log.scrollTop).toBe(40);

    await user.click(within(log).getByRole("button", { name: "Clear filters" }));
    expect(screen.getByRole("searchbox", { name: "Search game log" })).toHaveValue("");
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

    await user.click(screen.getByRole("button", { name: "Filters (0)" }));
    await user.selectOptions(screen.getByRole("combobox", { name: "Filter by turn" }), "2");

    expect(screen.getByText("Turn 2 · Upkeep")).toBeInTheDocument();
    expect(screen.queryByText("No matching events")).not.toBeInTheDocument();
  });

  it("keeps an engine-authored active player in a coalesced timeline divider", () => {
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

    const divider = screen.getByText(/Turn 2 — Chandra · Declare Attackers/);
    expect(divider).toBeInTheDocument();
    expect(divider).toHaveAttribute("data-boundary", "Turn");
    expect(divider).toHaveClass("border-cyan-700/70", "font-bold", "tracking-[0.14em]");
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
    expect(row).toHaveClass("border-l-red-400", "bg-red-950/25", "text-gray-100");
    expect(row?.querySelector('[aria-hidden="true"]')).toHaveTextContent("⚔");
    expect(row?.querySelector('[data-segment="Number"]')).toHaveClass("tabular-nums", "bg-white/10");
    expect(row?.querySelector('[data-segment="CardName"]')).toHaveClass("font-bold", "text-yellow-200");
    expect(cardButton).toHaveClass("min-h-11", "min-w-11", "-my-3");
    expect(row?.querySelector('[data-segment="PlayerName"]')).toHaveClass("font-bold");
    expect(row?.querySelector('[data-segment="Zone"]')).toHaveClass("bg-sky-950/70");
    expect(row?.querySelector('[data-segment="Keyword"]')).toHaveClass("bg-violet-950/70");
    expect(row?.querySelector('[data-segment="Mana"]')).toHaveClass("bg-amber-950/70");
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

    const divider = screen.getByText("T1 · Upkeep");
    expect(divider).toHaveAttribute("data-boundary", "Phase");
    expect(divider).toHaveClass("bg-gray-800/30", "font-semibold", "tracking-wider");
    expect(divider).not.toHaveClass("border-cyan-700/70", "font-bold");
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
    setViewportWidth(800);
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
    expect(screen.queryByRole("button", { name: /dock game log/i })).not.toBeInTheDocument();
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
      fireEvent.click(name ? screen.getByRole("button", { name }) : screen.getAllByRole("button", { name: "" }).at(-1)!);
    }

    it.each([
      ["lies face down on the battlefield", { ...BEARS, name: "Manifest", zone: "Battlefield", face_down: true, display_visible_to_viewer: false }],
      ["lies face down and only the viewer may look at it", { ...BEARS, zone: "Battlefield", face_down: true, display_visible_to_viewer: true }],
      ["is in a library", { ...BEARS, name: "Hidden Card", zone: "Library" }],
      ["is a copy of another card now", { ...BEARS, name: "Serra Angel", zone: "Battlefield" }],
    ] as const)("opens the named card when its object %s", (_, object) => {
      openName("Grizzly Bears", object as Parameters<typeof buildGameObject>[0]);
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
    render(<><GameLogPanel /><GameCardPreview /></>);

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
    await user.keyboard("{Control>}");
    expect(within(preview).getByRole("img", { name: "Bala Ged Recovery" })).toBeInTheDocument();
    await user.keyboard("{/Control}");
    expect(within(preview).getByRole("img", { name: land.name })).toBeInTheDocument();

    const closeLog = screen.getByRole("button", { name: "Close game log" });
    vi.spyOn(preview, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 100, 300, 420));
    const hitTest = vi.spyOn(document, "elementFromPoint").mockReturnValue(closeLog);
    await user.pointer({ keys: "[MouseLeft]", target: closeLog, coords: { clientX: 1300, clientY: 30 } });
    await waitFor(() => expect(useUiStore.getState().inspectedObjectId).toBeNull());
    expect(hitTest).toHaveBeenCalledWith(1300, 30);
    expect(useUiStore.getState().logPanelOpen).toBe(false);
  });

  function LogPanelWithShortcuts() {
    useKeyboardShortcuts();
    return <GameLogPanel />;
  }

  it("keeps Enter and Space on focused log controls out of the game shortcuts", () => {
    const gameState = buildGameState({ waiting_for: buildPriorityWaitingFor() });
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      gameMode: "ai",
      logHistory: [entry(0, "", {
        segments: [{ type: "CardName", value: { object_id: 42, name: "Aetherling" } }],
      })],
    });
    render(<LogPanelWithShortcuts />);
    dispatchActionMock.mockClear();

    for (const control of [
      screen.getByRole("button", { name: "Aetherling" }),
      screen.getByRole("button", { name: "Details" }),
    ]) {
      for (const key of ["Enter", " "]) {
        control.focus();
        const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
        fireEvent(control, event);
        expect(event.defaultPrevented).toBe(false);
        expect(dispatchActionMock).not.toHaveBeenCalled();
      }
    }
  });

  it("activates a clicked log control once while Enter is held", async () => {
    const user = userEvent.setup();
    const gameState = buildGameState({ waiting_for: buildPriorityWaitingFor() });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, gameMode: "ai", logHistory: [] });
    render(<LogPanelWithShortcuts />);
    const details = screen.getByRole("button", { name: "Details" });
    await user.click(details);
    expect(details).toHaveFocus();

    // The browser clicks the button for every Enter keydown that isn't prevented.
    const press = (repeat: boolean) => fireEvent.keyDown(details, { key: "Enter", code: "Enter", repeat });
    expect(press(false)).toBe(true);
    expect(press(true)).toBe(false);
    fireEvent.keyUp(details, { key: "Enter", code: "Enter" });
    expect(press(false)).toBe(true);
  });

  it("copies filtered entries with their translated context and announces success", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    useGameStore.setState({ logHistory: [entry(0, "casts Lightning Bolt")] });
    render(<GameLogPanel />);

    await user.click(screen.getByRole("button", { name: "Copy 1 filtered log entry" }));

    expect(writeText).toHaveBeenCalledWith("Turn 1 · Main Phase 1 · Stack: casts Lightning Bolt");
    expect(await screen.findByText("Log copied to clipboard")).toBeInTheDocument();
  });
});
