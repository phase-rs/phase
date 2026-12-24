/**
 * The Resolve All consent prompt through the real `GamePage` mount and the real
 * dispatch path. Seat 2 controls representative seat 1's turn (CR 723.5), so
 * the engine issues the answers to seat 2, and seat 2 must submit them.
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import { AdapterError, AdapterErrorCode } from "../../adapter/types.ts";
import type { EngineAdapter, GameAction, WaitingFor } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { GamePage } from "../GamePage.tsx";

vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));
vi.mock("../../game/sessionCleanup.ts", () => ({ clearPromptOverlayState: vi.fn() }));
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
vi.mock("../../components/multiplayer/ConcedeDialog.tsx", () => ({ ConcedeDialog: () => null }));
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

const consent: WaitingFor = {
  type: "ResolveAllConsent",
  data: { epoch: 4, representative: 1 },
};
const answers: GameAction[] = (["Grant", "Decline"] as const).map((type) => ({
  type: "RespondResolveAllConsent",
  data: { epoch: 4, decision: { type } },
}));

// Refusing as stale ends the dispatch right after the submit under test.
const submitAction = vi.fn(async () => {
  throw new AdapterError(AdapterErrorCode.STALE_ACTION, "stale", false);
});

function renderAs(seat: number, legalActions: GameAction[]) {
  const state = {
    ...gameStateFactory.withPlayers(0, 1, 2).build(),
    active_player: 1,
    priority_player: 0,
    turn_decision_controller: 2,
    waiting_for: consent,
  };
  act(() => {
    useGameStore.setState({
      gameId: "consent",
      gameMode: "online",
      gameState: state,
      waitingFor: consent,
      legalActions,
      adapter: { submitAction } as unknown as EngineAdapter,
    });
    useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: false });
    usePreferencesStore.setState({
      multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true,
    });
  });
  render(
    <MemoryRouter initialEntries={["/game/consent?mode=join"]}>
      <Routes>
        <Route path="/game/:id" element={<GamePage />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("GamePage Resolve All consent", () => {
  afterEach(() => {
    cleanup();
    submitAction.mockClear();
    act(() => {
      useGameStore.setState({ gameId: null, gameState: null, waitingFor: null, adapter: null });
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    });
  });

  it.each([
    ["Approve", answers[0]],
    ["Keep priority", answers[1]],
  ])("submits %s from the controller's seat", async (label, action) => {
    renderAs(2, answers);

    fireEvent.click(await screen.findByRole("button", { name: label }));

    await vi.waitFor(() => expect(submitAction).toHaveBeenCalledExactlyOnceWith(action, 2));
  });

  it("shows the controlled representative no consent dialog", () => {
    renderAs(1, []);

    expect(screen.queryByRole("button", { name: "Approve" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Keep priority" })).not.toBeInTheDocument();
  });
});
