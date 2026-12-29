import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import type { GameAction, WaitingFor } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { snapshotShortcutEnvironment } from "../../test/helpers/shortcutBoundaryHarness.tsx";
import { GamePage } from "../GamePage.tsx";

const { dispatchMock, dispatchActionMock } = vi.hoisted(() => ({
  dispatchMock: vi.fn(),
  dispatchActionMock: vi.fn(),
}));

vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));

vi.mock("../../game/sessionCleanup.ts", () => ({ clearPromptOverlayState: vi.fn() }));
vi.mock("../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => dispatchMock }));
vi.mock("../../game/dispatch.ts", () => ({
  dispatchAction: dispatchActionMock,
  dispatchResolveAll: vi.fn(),
  processRemoteUpdate: vi.fn(),
  restoreGameState: vi.fn(),
  currentSnapshot: new Map(),
}));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn(() => ({
    src: null,
    isLoading: false,
    isRotated: false,
    isFlip: false,
  })),
}));

vi.mock("../../hooks/useIsMobile.ts", () => ({
  useIsMobile: () => false,
  useIsCompactHeight: () => false,
}));
vi.mock("../../audio/useAudioContext.ts", () => ({ useAudioContext: () => undefined }));
vi.mock("../../hooks/useGameplayPreferencesSync.ts", () => ({
  useGameplayPreferencesSync: () => undefined,
}));
vi.mock("../../hooks/useCardDataMeta.ts", () => ({
  useCardDataMeta: () => null,
  formatRelativeDate: () => "",
}));

vi.mock("../../components/board/BattlefieldBackground.tsx", () => ({
  BattlefieldBackground: () => null,
}));
vi.mock("../../components/stack/StackDisplay.tsx", () => ({ StackDisplay: () => null }));
vi.mock("../../components/debug/DebugPanel.tsx", () => ({ DebugPanel: () => null }));
vi.mock("../../components/hud/HUD.tsx", () => ({ HUD: () => null }));
vi.mock("../../components/board/GameBoard.tsx", () => ({ GameBoard: () => null }));
vi.mock("../../components/modal/EngineLostModal.tsx", () => ({ EngineLostModal: () => null }));
vi.mock("../../components/modal/CardDataMissingModal.tsx", () => ({
  CardDataMissingModal: () => null,
}));
vi.mock("../../components/multiplayer/ConcedeDialog.tsx", () => ({
  ConcedeDialog: () => null,
}));
vi.mock("../../components/chrome/GameMenu.tsx", () => ({ GameMenu: () => null }));

vi.mock("../../stores/draftStore.ts", () => ({
  useDraftStore: vi.fn(() => ({
    phase: "idle",
    pool: [],
    picks: [],
    packs: [],
    currentPack: null,
    currentPickIndex: 0,
    draftComplete: false,
  })),
}));
vi.mock("../../services/quickDraftPersistence.ts", () => ({
  loadActiveQuickDraft: vi.fn(() => null),
  saveQuickDraftRun: vi.fn(),
  deleteQuickDraftRun: vi.fn(),
}));
vi.mock("../../adapter/draft-adapter.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/draft-adapter.ts")>()),
  createDraftAdapter: vi.fn(),
}));

const KEEP: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
const MULLIGAN: GameAction = {
  type: "MulliganDecision",
  data: { choice: { type: "Mulligan" } },
};

const OPEN_ROUND: WaitingFor = {
  type: "MulliganDecision",
  data: {
    pending: [
      { player: 0, mulligan_count: 0, phase: { type: "Declare" } },
      { player: 1, mulligan_count: 0, phase: { type: "Declare" } },
    ],
    free_first_mulligan: false,
  },
};

// The real GamePage, which mounts the global shortcut hook, showing the
// viewer's opening-hand mulligan panel. The panel is peekable, so it is a
// non-modal dialog.
describe("MulliganPanel global activation boundary", () => {
  let restoreEnvironment: () => void;

  beforeEach(() => {
    restoreEnvironment = snapshotShortcutEnvironment();
    dispatchMock.mockReset();
    dispatchActionMock.mockReset();
    const gameState = gameStateFactory.withPlayers(0, 1).waitingFor(OPEN_ROUND).build();
    act(() => {
      useGameStore.setState({
        gameId: "mulligan-keys",
        gameMode: "online",
        gameState,
        waitingFor: OPEN_ROUND,
        legalActions: [KEEP, MULLIGAN],
      });
      useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
      usePreferencesStore.setState({
        multiplayerBoardLayout: "focused",
        multiplayerSplitLayoutNudgeDismissed: true,
      });
      useUiStore.setState({ helpSheetOpen: false, flexEditMode: false });
    });
  });

  afterEach(() => {
    cleanup();
    restoreEnvironment();
  });

  function renderGamePage() {
    return render(
      <MemoryRouter initialEntries={["/game/mulligan-keys?mode=join"]}>
        <Routes>
          <Route path="/game/:id" element={<GamePage />} />
        </Routes>
      </MemoryRouter>,
    );
  }

  it("exposes the panel as a non-modal dialog named by its title", async () => {
    renderGamePage();
    const keep = await screen.findByRole("button", { name: "Keep Hand" });
    const dialog = screen.getByRole("dialog", { name: "Review your opening hand" });
    expect(dialog).not.toHaveAttribute("aria-modal");
    expect(dialog).toContainElement(keep);
    expect(dialog).toContainElement(screen.getByRole("button", { name: /^Mulligan/ }));
  });

  it.each(["{Enter}", " "])("keeps the hand from the focused button on %s", async (key) => {
    const user = userEvent.setup();
    renderGamePage();
    (await screen.findByRole("button", { name: "Keep Hand" })).focus();

    await user.keyboard(key);

    expect(dispatchMock.mock.calls).toEqual([[KEEP]]);
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  it("sends nothing on page Enter during either opening-hand decision", async () => {
    renderGamePage();
    await screen.findByRole("button", { name: "Keep Hand" });

    fireEvent.keyDown(document.body, { key: "Enter" });
    fireEvent.keyUp(document.body, { key: "Enter" });
    const waitingFor: WaitingFor = {
      type: "OpeningHandBottomCards",
      data: { pending: [{ player: 0, count: 1 }], reason: { type: "TinyLeadersMultiCommander" } },
    };
    act(() => useGameStore.setState({
      gameState: gameStateFactory.withPlayers(0, 1).waitingFor(waitingFor).build(),
      waitingFor,
      legalActions: [],
    }));
    fireEvent.keyDown(document.body, { key: "Enter" });

    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(dispatchMock).not.toHaveBeenCalled();
  });
});
