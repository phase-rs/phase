/**
 * The game-over screen can be collapsed so the final board stays reviewable:
 * the full-screen results overlay otherwise covers the game menu (log toggle,
 * Help → Export Replay) and the game log panel for good.
 *
 * `MotionGlobalConfig.skipAnimations` is the `GamePage.commanderTeardown` recipe:
 * the result buttons are gated on the title spring's `onAnimationComplete`,
 * which never settles under happy-dom's rAF.
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router";
import { MotionGlobalConfig } from "framer-motion";

import { GameOverScreen } from "../GamePage";
import { nextSnapshotSeq, type GameFormat, type GameLogEntry } from "../../adapter/types";
import { EngineWorkerClient } from "../../adapter/engine-worker-client";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import { SPECTATOR_PLAYER_ID } from "../../constants/game";
import { GameMenu } from "../../components/chrome/GameMenu";
import { dispatchAction } from "../../game/dispatch";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { buildFormatConfig, buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory";
import { setGameStoreForTest } from "../../test/helpers/gameStoreHelpers";
import { useDraftStore } from "../../stores/draftStore";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { useUiStore } from "../../stores/uiStore";

// The shortcuts' Enter would toggle auto-pass through this.
vi.mock("../../game/dispatch", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../game/dispatch")>()),
  dispatchAction: vi.fn(),
}));

/** The gameplay shortcut listener `GamePage` mounts. */
function ShortcutListener() {
  useKeyboardShortcuts();
  return null;
}

const realRecordMatchResult = useDraftStore.getState().recordMatchResult;
const { reportActiveMatchGameResult: realReportActiveMatchGameResult, endCommanderSession: realEndCommanderSession } =
  useMultiplayerDraftStore.getState();

function renderGameOver({ isOnlineMode = false }: { isOnlineMode?: boolean } = {}) {
  const gameState = gameStateFactory.withPlayers(0, 1).gameOver(0).build();
  setGameStoreForTest({ gameState });
  return render(
    <MemoryRouter initialEntries={["/game/test-game?mode=ai"]}>
      <GameOverScreen
        winner={0}
        mode={isOnlineMode ? "online" : "ai"}
        seatMode="ai"
        isOnlineMode={isOnlineMode}
      />
    </MemoryRouter>,
  );
}

function renderResult(seatMode: "online" | "spectate" = "online") {
  // Like GamePage, use the separately delivered wait rather than the board's.
  function Result() {
    const waitingFor = useGameStore((s) => s.waitingFor);
    return waitingFor?.type === "GameOver"
      ? <GameOverScreen winner={waitingFor.data.winner} mode={seatMode} seatMode={seatMode} isOnlineMode />
      : null;
  }
  return render(<MemoryRouter><Result /></MemoryRouter>);
}

const teamLayouts: Array<{ format: GameFormat; sides: [number[], number[]]; hordes?: number[] }> = [
  { format: "TwoHeadedGiant", sides: [[0, 1], [2, 3]] },
  { format: "Archenemy", sides: [[0], [1, 2, 3]] },
  { format: "Horde", sides: [[0], [1, 2, 3]], hordes: [0] },
  { format: "Horde", sides: [[0, 1], [2, 3]], hordes: [2, 3] },
];

const teamResults = teamLayouts.flatMap(({ format, sides, hordes }) => sides.flatMap(
  (winningSide) => [0, 1, 2, 3].map((seat) => ({
    format,
    hordes,
    seat,
    winner: winningSide[0],
    winningSide,
    title: winningSide.includes(seat) ? "VICTORY" : "DEFEAT",
  })),
));

function captureDownload() {
  const blobUrl = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:game-over-export");
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  const filenames: string[] = [];
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
    filenames.push(this.download);
  });
  return {
    filenames,
    text: async () => {
      const body = blobUrl.mock.lastCall?.[0];
      if (!(body instanceof Blob)) throw new Error("No file was downloaded");
      return body.text();
    },
  };
}

describe("GameOverScreen — reviewing the board after the game", () => {
  beforeEach(() => {
    MotionGlobalConfig.skipAnimations = true;
  });

  afterEach(() => {
    MotionGlobalConfig.skipAnimations = false;
    cleanup();
    useGameStore.getState().reset();
    useDraftStore.setState({ recordMatchResult: realRecordMatchResult });
    useMultiplayerDraftStore.setState({
      reportActiveMatchGameResult: realReportActiveMatchGameResult,
      endCommanderSession: realEndCommanderSession,
    });
    useUiStore.setState({ gameMenuOpen: false });
    useMultiplayerStore.setState({ activePlayerId: null });
    vi.restoreAllMocks();
  });

  it.each(teamResults)("$format ($hordes), winner $winner, seat $seat: $title", ({
    format, hordes, seat, winner, winningSide, title,
  }) => {
    useMultiplayerStore.setState({ activePlayerId: seat });
    setGameStoreForTest({
      gameState: gameStateFactory.withPlayers(0, 1, 2, 3).gameOver(winner).build({
        format_config: buildFormatConfig({ format }),
        horde_seats: hordes,
        derived: { game_winners: winningSide },
      }),
    });

    renderResult();

    expect(screen.getByRole("heading", { name: title })).toBeInTheDocument();
  });

  // Door to Nothingness took hero 1 out; later the archenemy, seat 0, conceded.
  it("shows a win to a hero who is out and reads the archenemy's life", async () => {
    useMultiplayerStore.setState({ activePlayerId: 1, isSpectator: true });
    try {
      setGameStoreForTest({
        gameState: gameStateFactory
          .withPlayers(
            { id: 0, life: 31, is_eliminated: true },
            { id: 1, life: 17, is_eliminated: true },
            { id: 2, life: 23 },
            { id: 3, life: 12 },
          )
          .gameOver(2).build({
            format_config: buildFormatConfig({ format: "Archenemy" }),
            eliminated_players: [1, 0],
            derived: { game_winners: [1, 2, 3], teammates: { 0: [], 1: [2, 3], 2: [1, 3], 3: [1, 2] } },
          }),
      });

      renderResult();

      expect.soft(screen.queryByRole("heading", { name: "VICTORY" })).toBeInTheDocument();
      // Heroes share no life: each teammate's total is listed beside the archenemy's.
      expect((await screen.findAllByRole("listitem")).map((line) => line.textContent))
        .toEqual(["You:17", "Opp 3:23", "Opp 4:12", "Opp 1:31"]);
    } finally {
      useMultiplayerStore.setState({ isSpectator: false });
    }
  });

  it("reads the opponent's life, not the life of the teammate in the next seat", async () => {
    useMultiplayerStore.setState({ activePlayerId: 0 });
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers({ id: 0, life: 24 }, { id: 1, life: 24 }, { id: 2, life: 0 }, { id: 3, life: 0 })
        .gameOver(0).build({
          format_config: buildFormatConfig({ format: "TwoHeadedGiant" }),
          // As the engine sends it: a side that is out has no pool entry, and no seat has a starting total of its own.
          derived: {
            game_winners: [0, 1], teammates: { 0: [1], 1: [0], 2: [3], 3: [2] },
            shared_life: [{ current: 24, starting: 30, members: [0, 1] }],
            life_projections: { 0: { tier: "High" }, 1: { tier: "High" }, 2: { tier: "Low" }, 3: { tier: "Low" } },
          },
        }),
    });

    renderResult();

    // A side that is out has no total the engine publishes, so its names stand alone.
    expect((await screen.findAllByRole("listitem")).map((line) => line.textContent))
      .toEqual(["You:24", "Opp 3 and Opp 4"]);
  });

  it.each([
    { seat: 0, expected: ["You:17", "Opp 3 and Opp 4"] },
    { seat: 2, expected: ["You", "Opp 1 and Opp 2:17"] },
  ])("shows seat $seat no share of a team that is out as its total", async ({ seat, expected }) => {
    useMultiplayerStore.setState({ activePlayerId: seat });
    setGameStoreForTest({
      gameState: gameStateFactory
        // The damaged seat alone carries the loss: -15 and 15 are shares, the team ended on 0.
        .withPlayers({ id: 0, life: 9 }, { id: 1, life: 8 }, { id: 2, life: -15 }, { id: 3, life: 15 })
        .gameOver(0).build({
          format_config: buildFormatConfig({ format: "TwoHeadedGiant" }),
          derived: {
            game_winners: [0, 1], teammates: { 0: [1], 1: [0], 2: [3], 3: [2] },
            shared_life: [{ current: 17, starting: 30, members: [0, 1] }],
            life_projections: { 0: { tier: "High" }, 1: { tier: "High" }, 2: { tier: "Low" }, 3: { tier: "Low" } },
          },
        }),
    });

    renderResult();

    expect((await screen.findAllByRole("listitem")).map((line) => line.textContent)).toEqual(expected);
  });

  const table = (extra: Parameters<ReturnType<typeof gameStateFactory.withPlayers>["build"]>[0] = {}) => gameStateFactory
    .withPlayers({ id: 0, life: 21 }, { id: 1, life: 0, is_eliminated: true }, { id: 2, life: 40 }, { id: 3, life: -3, is_eliminated: true })
    .gameOver(2).build({
      format_config: buildFormatConfig({ format: "Commander" }),
      seat_order: [0, 1, 2, 3],
      derived: {
        game_winners: [2], starting_life: { 0: 40, 1: 40, 2: 40, 3: 40 },
        life_projections: { 0: { tier: "Mid" }, 1: { tier: "Low" }, 2: { tier: "High" }, 3: { tier: "Low" } },
      },
      ...extra,
    });
  const lines = async () => (await screen.findAllByRole("listitem")).map((line) => line.textContent);

  it("names each of several opponents with their own life, in seat order from the player", async () => {
    useMultiplayerStore.setState({ activePlayerId: 2, playerNames: new Map([[0, "Tasigur"], [3, "Ajani"]]) });
    try {
      setGameStoreForTest({ gameState: table() });
      renderResult();
      expect(await lines()).toEqual(["You:40", "Ajani:-3", "Tasigur:21", "Opp 2:0"]);
      expect(screen.queryByText(/Opponent:/)).toBeNull();
    } finally {
      useMultiplayerStore.setState({ playerNames: new Map() });
    }
  });

  it("shows a spectator every player and no life of their own", async () => {
    useMultiplayerStore.setState({ activePlayerId: SPECTATOR_PLAYER_ID });
    setGameStoreForTest({ gameState: table() });
    renderResult("spectate");
    expect(await lines()).toEqual(["Opp 1:21", "Opp 2:0", "Opp 3:40", "Opp 4:-3"]);
  });

  it("shows a spectator a team's shared life once, beside every member's name", async () => {
    useMultiplayerStore.setState({ activePlayerId: SPECTATOR_PLAYER_ID });
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers({ id: 0, life: 0, is_eliminated: true }, { id: 1, life: 20 }, { id: 2, life: 10 }, { id: 3, life: 10 })
        .gameOver(1).build({
          format_config: buildFormatConfig({ format: "ArchenemyCommander" }),
          derived: {
            game_winners: [1, 2, 3], teammates: { 1: [2, 3], 2: [1, 3], 3: [1, 2] }, starting_life: { 0: 60 },
            shared_life: [{ current: 40, starting: 60, members: [1, 2, 3] }],
            life_projections: { 0: { tier: "Low" }, 1: { tier: "High" }, 2: { tier: "High" }, 3: { tier: "High" } },
          },
        }),
    });
    renderResult("spectate");
    expect(await lines()).toEqual(["Opp 1:0", "Opp 2, Opp 3, and Opp 4:40"]);
  });

  it("keeps each team's seats together after a draw that leaves nobody in", async () => {
    useMultiplayerStore.setState({ activePlayerId: SPECTATOR_PLAYER_ID });
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers(...[-15, 15, 4, -4].map((life, id) => ({ id, life, is_eliminated: true })))
        .gameOver(null).build({
          format_config: buildFormatConfig({ format: "TwoHeadedGiant" }),
          // With no side left in, the engine sends neither a pool nor an individual starting total.
          derived: {
            teammates: { 0: [1], 1: [0], 2: [3], 3: [2] },
            life_projections: { 0: { tier: "Low" }, 1: { tier: "Low" }, 2: { tier: "Low" }, 3: { tier: "Low" } },
          },
        }),
    });
    renderResult("spectate");
    // Each seat stores only its share of the 0 its team ended on, and the engine publishes no total for either.
    expect(await lines()).toEqual(["Opp 1 and Opp 2", "Opp 3 and Opp 4"]);
  });

  it("names a team that is out with no total, beside the total of the team still in", async () => {
    useMultiplayerStore.setState({ activePlayerId: SPECTATOR_PLAYER_ID });
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers(
          { id: 0, life: 9 }, { id: 1, life: 8 },
          { id: 2, life: -15, is_eliminated: true }, { id: 3, life: 15, is_eliminated: true },
        )
        .gameOver(0).build({
          format_config: buildFormatConfig({ format: "TwoHeadedGiant" }),
          derived: {
            game_winners: [0, 1], teammates: { 0: [1], 1: [0], 2: [3], 3: [2] },
            shared_life: [{ current: 17, starting: 30, members: [0, 1] }],
            life_projections: { 0: { tier: "Mid" }, 1: { tier: "Mid" }, 2: { tier: "Low" }, 3: { tier: "Low" } },
          },
        }),
    });
    renderResult("spectate");
    expect(await lines()).toEqual(["Opp 1 and Opp 2:17", "Opp 3 and Opp 4"]);
  });

  it("shows no totals from a board that is not the final one", async () => {
    useMultiplayerStore.setState({ activePlayerId: 0 });
    setGameStoreForTest({ gameState: { ...table(), waiting_for: { type: "Priority", data: { player: 0 } } } });
    renderResult();
    act(() => useGameStore.setState({ waitingFor: { type: "GameOver", data: { winner: 2 } } }));
    expect(await screen.findByRole("button", { name: "Final board unavailable" })).toBeInTheDocument();
    expect(screen.queryAllByRole("listitem")).toEqual([]);
    expect(screen.queryByText(/^You:/)).toBeNull();
    act(() => useGameStore.setState({ gameState: table() }));
    expect(await lines()).toHaveLength(4);
  });

  it("shows each Horde seat's own library beside the survivors' one total", async () => {
    useMultiplayerStore.setState({ activePlayerId: 0 });
    setGameStoreForTest({
      gameState: gameStateFactory.withPlayers(
        { id: 0, life: 30 }, { id: 1, life: 10 },
        { id: 2, has_no_life_total: true, library: [90, 91] }, { id: 3, has_no_life_total: true, library: [92] },
      ).gameOver(2).build({
        format_config: buildFormatConfig({ format: "Horde" }),
        seat_order: [0, 1, 2, 3], horde_seats: [2, 3],
        derived: {
          game_winners: [2, 3], teammates: { 0: [1], 1: [0], 2: [3], 3: [2] },
          shared_life: [{ current: 40, starting: 60, members: [0, 1] }],
          life_projections: { 0: { tier: "High" }, 1: { tier: "High" } },
        },
      }),
    });
    renderResult();
    expect(await lines()).toEqual(["You:40", "Opp 3:Library (2 cards)", "Opp 4:Library (1 card)"]);
  });

  it("uses teammates for a winner-only delivery over an older non-terminal board", () => {
    useMultiplayerStore.setState({ activePlayerId: 1 });
    setGameStoreForTest({
      gameState: gameStateFactory.withPlayers(0, 1, 2, 3).priority(0).build({
        format_config: buildFormatConfig({ format: "TwoHeadedGiant" }),
        derived: { teammates: { 0: [1], 1: [0], 2: [3], 3: [2] } },
      }),
    });
    renderResult();

    act(() => useGameStore.setState({ waitingFor: { type: "GameOver", data: { winner: 0 } } }));

    expect(screen.getByRole("heading", { name: "VICTORY" })).toBeInTheDocument();
  });

  it.each([
    { seat: 0, winner: 0, title: "VICTORY", seatMode: "online" },
    { seat: 1, winner: 0, title: "DEFEAT", seatMode: "online" },
    { seat: 0, winner: null, title: "DRAW", seatMode: "online" },
    { seat: null, winner: 0, title: "GAME OVER", seatMode: "online" },
    { seat: SPECTATOR_PLAYER_ID, winner: 0, title: "GAME OVER", seatMode: "spectate" },
  ] as const)("keeps the $seatMode result $title for seat $seat and winner $winner", ({ seat, winner, title, seatMode }) => {
    useMultiplayerStore.setState({ activePlayerId: seat });
    setGameStoreForTest({ gameState: gameStateFactory.withPlayers(0, 1).gameOver(winner).build() });

    renderResult(seatMode);

    expect(screen.getByRole("heading", { name: title })).toBeInTheDocument();
  });

  it("exports every kept public log entry online, whatever the panel filters show, without offering Save Replay", async () => {
    const download = captureDownload();
    const gameState = gameStateFactory.withPlayers(0, 1).gameOver(0).build();
    const publicEntries: GameLogEntry[] = Array.from({ length: 3 }, (_, index) => ({
      seq: index,
      turn: 1,
      phase: "PreCombatMain",
      category: "Game",
      presentation: { importance: "Detail", tone: "Neutral", boundary: "None", visibility: "Public" },
      segments: [{ type: "Text", value: `Public event ${index}` }],
    }));
    const privateEntry: GameLogEntry = {
      ...publicEntries[0],
      presentation: { importance: "Detail", tone: "Neutral", boundary: "None", visibility: "HiddenInformation" },
      segments: [{ type: "Text", value: "Private hand contents" }],
    };
    act(() => {
      useGameStore.getState().commitEngineSnapshot({
        state: gameState, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
      }, { logEntries: [...publicEntries, privateEntry] });
    });
    renderResult();

    await userEvent.click(await screen.findByRole("button", { name: "Save Log" }));

    expect(download.filenames).toEqual([expect.stringMatching(/^phase-log-.*\.json$/)]);
    const exported = await download.text();
    expect(exported).toContain("Public event 0");
    expect(exported).toContain("Public event 2");
    expect(exported).not.toContain("Private hand contents");
    expect(await screen.findByRole("status")).toHaveTextContent(`Exported ${download.filenames[0]}.`);
    expect(screen.queryByRole("button", { name: "Save Replay" })).not.toBeInTheDocument();
  });

  it("downloads an available local replay and reports when exporting fails", async () => {
    const download = captureDownload();
    const adapter = new WasmAdapter();
    // Skip launching a WASM worker; keep the adapter, export service, and download path real.
    const worker: EngineWorkerClient = Object.create(EngineWorkerClient.prototype);
    vi.spyOn(adapter, "getEngineClient").mockReturnValue(worker);
    vi.spyOn(worker, "hasReplayRecording").mockResolvedValue(true);
    const replayJson = '{"version":1,"actions":[]}';
    const exportReplay = vi.spyOn(worker, "exportReplayLog").mockResolvedValue(replayJson);
    setGameStoreForTest({ adapter });
    renderGameOver();

    const saveReplay = await screen.findByRole("button", { name: "Save Replay" });
    await userEvent.click(saveReplay);

    expect(download.filenames).toEqual([expect.stringMatching(/^phase-replay-.*\.json$/)]);
    expect(await download.text()).toBe(replayJson);
    expect(await screen.findByRole("status")).toHaveTextContent(`Replay saved as ${download.filenames[0]}.`);

    exportReplay.mockRejectedValueOnce(new Error("Recording could not be read"));
    await userEvent.click(saveReplay);
    expect(await screen.findByRole("status")).toHaveTextContent("Could not export the replay.");
  });

  it("presses a result button once however long Enter is held", async () => {
    renderGameOver();
    const saveLog = await screen.findByRole("button", { name: "Save Log" });

    // fireEvent returns false when the browser's own press was prevented.
    expect(fireEvent.keyDown(saveLog, { key: "Enter" })).toBe(true);
    expect(fireEvent.keyDown(saveLog, { key: "Enter", repeat: true })).toBe(false);
  });

  it("collapses the results overlay into a banner that keeps the outcome", async () => {
    renderGameOver();

    await userEvent.click(await screen.findByRole("button", { name: "View Board" }));

    const banner = screen.getByRole("region", { name: "Game over: reviewing the board" });
    expect(banner).toHaveTextContent("VICTORY");
    // The full-screen overlay and its exits are gone while reviewing.
    expect(screen.queryByRole("button", { name: "Rematch" })).toBeNull();
    expect(screen.queryByRole("button", { name: "View Board" })).toBeNull();
    // The pressed button unmounted, so focus moves to its counterpart.
    expect(screen.getByRole("button", { name: "Show Results" })).toHaveFocus();
  });

  it("restores the results overlay and its exits from the banner", async () => {
    renderGameOver();

    await userEvent.click(await screen.findByRole("button", { name: "View Board" }));
    await userEvent.click(screen.getByRole("button", { name: "Show Results" }));

    expect(await screen.findByRole("button", { name: "Rematch" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Return to Menu" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Game over: reviewing the board" })).toBeNull();
    expect(screen.getByRole("button", { name: "View Board" })).toHaveFocus();
  });

  // The game menu's dropdown opens under the board's paint containment, below
  // this banner's portal, so the banner steps aside while the menu is open.
  it("steps the banner aside while the game menu is open", async () => {
    renderGameOver();
    await userEvent.click(await screen.findByRole("button", { name: "View Board" }));
    const bannerName = { name: "Game over: reviewing the board" };
    // Reach guard: the banner is up while the menu is closed.
    expect(screen.getByRole("region", bannerName)).toBeInTheDocument();

    act(() => useUiStore.getState().setGameMenuOpen(true));
    expect(screen.queryByRole("region", bannerName)).toBeNull();

    act(() => useUiStore.getState().setGameMenuOpen(false));
    expect(screen.getByRole("region", bannerName)).toBeInTheDocument();
  });

  // A keyboard user can tab from the open dropdown to View Board. Pressing it
  // closes the menu, so the banner — and its focus target — renders.
  it("closes an open game menu when the board is reviewed", async () => {
    renderGameOver();
    const viewBoard = await screen.findByRole("button", { name: "View Board" });
    act(() => useUiStore.getState().setGameMenuOpen(true));

    await userEvent.click(viewBoard);

    expect(useUiStore.getState().gameMenuOpen).toBe(false);
    expect(screen.getByRole("button", { name: "Show Results" })).toHaveFocus();
  });

  // The page mounts the gameplay shortcuts, whose Enter toggles auto-pass. After
  // the game, Enter on a focused button must press that button instead.
  it("activates View Board and Show Results with Enter while the page shortcuts listen", async () => {
    const user = userEvent.setup();
    render(<ShortcutListener />);
    renderGameOver();
    const viewBoard = await screen.findByRole("button", { name: "View Board" });

    viewBoard.focus();
    await user.keyboard("{Enter}");
    const showResults = screen.getByRole("button", { name: "Show Results" });
    expect(showResults).toHaveFocus();

    await user.keyboard("{Enter}");
    expect(screen.getByRole("button", { name: "View Board" })).toHaveFocus();
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  // A reopened online result is shown from its cached summary before its final
  // view is fetched, and may never get one. The board then is none, or the last
  // one seen in play: neither is the board the game ended on.
  it.each([
    ["no board", null],
    ["the last board seen in play", gameStateFactory.withPlayers(0, 1).priority(0).build()],
  ])("offers no board review for a summary-only result with %s, until the final view arrives", async (_kind, board) => {
    const gameOver = { type: "GameOver" as const, data: { winner: 0 } };
    act(() => useGameStore.setState({ gameState: board, waitingFor: gameOver }));
    render(
      <MemoryRouter initialEntries={["/game/test-game?mode=online"]}>
        <GameOverScreen winner={0} mode="online" seatMode="online" isOnlineMode />
      </MemoryRouter>,
    );

    expect(await screen.findByRole("button", { name: "Final board unavailable" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "View Board" })).toBeNull();

    // The refreshed delivery installs its validated final view.
    act(() => useGameStore.setState({ gameState: gameStateFactory.withPlayers(0, 1).gameOver(0).build() }));

    await userEvent.click(screen.getByRole("button", { name: "View Board" }));
    expect(screen.getByRole("region", { name: "Game over: reviewing the board" })).toBeInTheDocument();
  });

  it("offers board review alongside the online exit too", async () => {
    renderGameOver({ isOnlineMode: true });

    expect(await screen.findByRole("button", { name: "Back to Lobby" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "View Board" })).toBeInTheDocument();
  });

  it("keeps the game's duration fixed at its end while the board is reviewed", async () => {
    let now = 1_060_000;
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    try {
      setGameStoreForTest({ gameState: gameStateFactory.withPlayers(0, 1).gameOver(0).build() });
      render(
        <MemoryRouter initialEntries={["/game/test-game?mode=ai"]}>
          <GameOverScreen winner={0} mode="ai" seatMode="ai" gameStartedAt={1_000_000} />
        </MemoryRouter>,
      );
      expect(await screen.findByText("Duration: 1:00")).toBeInTheDocument();

      // A minute spent looking at the board is not part of the game.
      now = 1_120_000;
      await userEvent.click(screen.getByRole("button", { name: "View Board" }));
      await userEvent.click(screen.getByRole("button", { name: "Show Results" }));

      expect(await screen.findByText("Duration: 1:00")).toBeInTheDocument();
      expect(screen.queryByText("Duration: 2:00")).toBeNull();
    } finally {
      clock.mockRestore();
    }
  });

  // The draft result is reported by an effect of this screen. Reviewing the
  // board must not unmount it: a remount would lose the recorded state and
  // report the result a second time.
  it("keeps reporting the quick-draft result while the board is reviewed", async () => {
    let finishRecording!: () => void;
    const recordMatchResult = vi.fn(
      () => new Promise<void>((resolve) => { finishRecording = resolve; }),
    );
    useDraftStore.setState({ recordMatchResult });
    setGameStoreForTest({
      gameState: gameStateFactory.withPlayers(0, 1).gameOver(0).build(),
      gameId: "draft-game",
    });
    render(
      <MemoryRouter initialEntries={["/game/draft-game?source=draft&draftId=run-1"]}>
        <GameOverScreen winner={0} mode="ai" seatMode="ai" />
      </MemoryRouter>,
    );

    // Reach guard: the draft exit exists and waits on the recording.
    expect(await screen.findByRole("button", { name: "Continue Run" })).toBeDisabled();
    expect(recordMatchResult).toHaveBeenCalledWith("draft-game", "win");

    // The recording finishes while the player is looking at the board.
    await userEvent.click(screen.getByRole("button", { name: "View Board" }));
    await act(async () => finishRecording());
    await userEvent.click(screen.getByRole("button", { name: "Show Results" }));

    expect(await screen.findByRole("button", { name: "Continue Run" })).toBeEnabled();
    expect(recordMatchResult).toHaveBeenCalledTimes(1);
  });

  // Reviewing the board uncovers the game menu. Its live draft exit records a
  // loss or leaves the pod at once, so after the game it must not be offered:
  // the results screen's exit waits for the real result.
  it.each([
    {
      kind: "quick draft",
      route: "/game/draft-game?source=draft&draftId=run-1",
      exitOnResults: "Continue Run",
    },
    { kind: "draft pod match", route: "/game/draft-game?mode=draft-match", exitOnResults: "Back to Draft" },
  ])("leaves the $kind result to the results screen while the board is reviewed", async ({ route, exitOnResults }) => {
    const recordMatchResult = vi.fn(() => new Promise<void>(() => {}));
    const reportActiveMatchGameResult = vi.fn(() => new Promise<void>(() => {}));
    const endCommanderSession = vi.fn(() => Promise.resolve());
    useDraftStore.setState({ recordMatchResult });
    useMultiplayerDraftStore.setState({ reportActiveMatchGameResult, endCommanderSession });
    setGameStoreForTest({
      gameState: gameStateFactory.withPlayers(0, 1).gameOver(0).build(),
      gameId: "draft-game",
    });
    const isPod = route.includes("draft-match");
    render(
      <MemoryRouter initialEntries={[route]}>
        <GameMenu
          gameId="draft-game"
          isAiMode
          isOnlineMode={false}
          showAiHand={false}
          onToggleAiHand={vi.fn()}
          logPanelOpen={false}
          onToggleGameLog={vi.fn()}
          onSettingsClick={vi.fn()}
          onHelpClick={vi.fn()}
          gameOver
        />
        <GameOverScreen winner={0} mode={isPod ? "draft-match" : "ai"} seatMode="ai" />
      </MemoryRouter>,
    );
    // Reach guard: the result is still being recorded, so the results exit waits.
    expect(await screen.findByRole("button", { name: exitOnResults })).toBeDisabled();

    await userEvent.click(screen.getByRole("button", { name: "View Board" }));
    await userEvent.click(screen.getByRole("button", { name: "Game menu" }));

    // Reach guard: the menu is open over the board.
    expect(screen.getByRole("button", { name: "Settings" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Back to Draft" })).toBeNull();
    if (isPod) {
      expect(reportActiveMatchGameResult).toHaveBeenCalledWith(0);
    } else {
      expect(recordMatchResult).toHaveBeenCalledWith("draft-game", "win");
    }
    expect(recordMatchResult).not.toHaveBeenCalledWith("draft-game", "loss");
    expect(endCommanderSession).not.toHaveBeenCalled();
  });
});
