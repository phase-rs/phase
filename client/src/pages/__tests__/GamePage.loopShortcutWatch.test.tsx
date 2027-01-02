import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import {
  buildRespondToShortcutWaitingFor,
  gameStateFactory,
} from "../../test/factories/gameStateFactory.ts";
import { GamePage } from "../GamePage.tsx";

const { dispatchMock } = vi.hoisted(() => ({ dispatchMock: vi.fn() }));

vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));
vi.mock("../../game/sessionCleanup.ts", () => ({ clearPromptOverlayState: vi.fn() }));
vi.mock("../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => dispatchMock }));
vi.mock("../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../game/dispatch.ts")>()),
  dispatchAction: vi.fn(),
  dispatchResolveAll: vi.fn(),
  processRemoteUpdate: vi.fn(),
  restoreGameState: vi.fn(),
}));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn(() => ({ src: null, isLoading: false, isRotated: false, isFlip: false })),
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
vi.mock("../../components/board/BattlefieldBackground.tsx", () => ({ BattlefieldBackground: () => null }));
vi.mock("../../components/stack/StackDisplay.tsx", () => ({ StackDisplay: () => null }));
vi.mock("../../components/debug/DebugPanel.tsx", () => ({ DebugPanel: () => null }));
vi.mock("../../components/hud/HUD.tsx", () => ({ HUD: () => null }));
vi.mock("../../components/board/GameBoard.tsx", () => ({ GameBoard: () => null }));
vi.mock("../../components/modal/EngineLostModal.tsx", () => ({ EngineLostModal: () => null }));
vi.mock("../../components/modal/CardDataMissingModal.tsx", () => ({ CardDataMissingModal: () => null }));
vi.mock("../../components/multiplayer/ConcedeDialog.tsx", () => ({ ConcedeDialog: () => null }));
vi.mock("../../components/chrome/GameMenu.tsx", () => ({ GameMenu: () => null }));
vi.mock("../../stores/draftStore.ts", () => ({
  useDraftStore: vi.fn(() => ({
    phase: "idle", pool: [], picks: [], packs: [], currentPack: null, currentPickIndex: 0, draftComplete: false,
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

function gamePageTree() {
  return (
    <MemoryRouter initialEntries={["/game/shortcut-watch?mode=join"]}>
      <Routes>
        <Route path="/game/:id" element={<GamePage />} />
      </Routes>
    </MemoryRouter>
  );
}

const WATCH = "Seat 2 proposed a loop shortcut. Waiting for Seat 1 to accept it or shorten it.";

describe("GamePage shortcut watch overlay", () => {
  beforeEach(() => {
    const waitingFor = buildRespondToShortcutWaitingFor({ player: 0, proposal: { proposer: 1 } });
    const state = { ...gameStateFactory.withPlayers(0, 1).build(), waiting_for: waitingFor };
    act(() => {
      useGameStore.setState({ gameId: "shortcut-watch", gameMode: "online", gameState: state, waitingFor });
      useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
      usePreferencesStore.setState({ multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true });
    });
  });

  afterEach(() => {
    cleanup();
    act(() => {
      useGameStore.setState({ gameId: null, gameState: null, waitingFor: null, adapter: null });
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    });
  });

  it("shows a seat that cannot answer the page's read-only view, outside the peeked dialog host", async () => {
    const view = render(gamePageTree());
    expect(await screen.findByRole("button", { name: "Accept" })).toBeInTheDocument();
    const peekTab = screen.getByLabelText("Move dialog out of the way");
    const host = peekTab.closest<HTMLElement>(`.fixed.inset-0.${GAME_Z_LAYER.dialogHost}`);
    expect(host).not.toBeNull();
    fireEvent.click(peekTab);
    await waitFor(() => expect(host?.style.transform).toMatch(/translate/));

    act(() => {
      useMultiplayerStore.setState({ activePlayerId: 1 });
      view.rerender(gamePageTree());
    });

    const watch = await screen.findByText(WATCH);
    expect(screen.queryByRole("button", { name: "Accept" })).toBeNull();
    expect(host?.style.transform).toMatch(/translate/);
    expect(host?.contains(watch)).toBe(false);
    for (let node = watch.parentElement; node; node = node.parentElement) {
      expect(node.style.transform || "none").toBe("none");
    }
  });
});
