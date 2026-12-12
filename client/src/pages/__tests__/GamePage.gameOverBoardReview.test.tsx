/**
 * The game-over screen can be collapsed so the final board stays reviewable:
 * the full-screen results overlay otherwise covers the game menu (log toggle,
 * Help → Export Replay) and the game log panel for good.
 *
 * `MotionGlobalConfig.skipAnimations` is the `GamePage.commanderTeardown` recipe:
 * the result buttons are gated on the title spring's `onAnimationComplete`,
 * which never settles under happy-dom's rAF.
 */
import { act, cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router";
import { MotionGlobalConfig } from "framer-motion";

import { GameOverScreen } from "../GamePage";
import { GameMenu } from "../../components/chrome/GameMenu";
import { dispatchAction } from "../../game/dispatch";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { setGameStoreForTest } from "../../test/helpers/gameStoreHelpers";
import { useDraftStore } from "../../stores/draftStore";
import { useGameStore } from "../../stores/gameStore";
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
