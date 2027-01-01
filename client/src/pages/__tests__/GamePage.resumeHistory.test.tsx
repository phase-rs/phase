/**
 * GamePage — failed local resume history contract.
 *
 * The router is REAL (`createMemoryRouter` + `RouterProvider`): the page's
 * push-vs-replace decision is driven by the router's `useNavigationType()`,
 * so mocking navigation hooks would test the mock rather than the contract.
 * GameProvider is mocked only to capture `onResumeFailed` and `onNoDeck`.
 *
 * Rows covered from the save-resume history table: 1, 3, 4, 5, 6, 7, 8, 9, 11,
 * plus a non-resume `onNoDeck(reason)` on a POP entry (must still push).
 */
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  createMemoryRouter,
  Outlet,
  RouterProvider,
  useLocation,
  useNavigate,
  useNavigationType,
  type DataRouter,
  type RouteObject,
} from "react-router";
import { MotionGlobalConfig } from "framer-motion";

import { GamePage } from "../GamePage";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";

// ── Hoisted mock state ───────────────────────────────────────────────────────

const { mockSetGameState, storeOverrides } = vi.hoisted(() => ({
  mockSetGameState: vi.fn(),
  storeOverrides: {
    gameState: null as unknown,
    waitingFor: null as unknown,
  },
}));

const { mockMultiplayerState, mockUseMultiplayerStore } = vi.hoisted(() => {
  const mockMultiplayerState = {
    serverInfo: null,
    activePlayerId: 0,
    disconnectedPlayers: new Set<number>(),
    playerNames: new Map<string, string>(),
    playerAvatars: new Map<string, string>(),
    connectionStatus: "disconnected",
    isSpectator: false,
    toasts: new Map<string, { message: string; expiresAt: number; showCountdown: boolean }>(),
    hostGameCode: null,
    hostingStatus: "idle",
    playerSlots: [] as unknown[],
    displayName: "",
    setConnectionStatus: vi.fn(),
    setActionPending: vi.fn(),
    setLatency: vi.fn(),
    clearToast: vi.fn(),
    showToast: vi.fn(),
  };
  const mockUseMultiplayerStore = Object.assign(
    vi.fn((selector?: (s: typeof mockMultiplayerState) => unknown) =>
      selector ? selector(mockMultiplayerState) : mockMultiplayerState,
    ),
    { getState: () => mockMultiplayerState, setState: vi.fn() },
  );
  return { mockMultiplayerState, mockUseMultiplayerStore };
});

// ── Mock heavy dependencies (mirrors GamePage.commanderTeardown.test.tsx) ─────

let capturedOnNoDeck: ((reason?: string, bracketViolation?: boolean) => void) | undefined;
let capturedOnResumeFailed: ((reason: string) => void) | undefined;
vi.mock("../../providers/GameProvider", () => ({
  GameProvider: ({
    children,
    onNoDeck,
    onResumeFailed,
  }: {
    children: React.ReactNode;
    onNoDeck?: (reason?: string, bracketViolation?: boolean) => void;
    onResumeFailed?: (reason: string) => void;
  }) => {
    capturedOnNoDeck = onNoDeck;
    capturedOnResumeFailed = onResumeFailed;
    return <>{children}</>;
  },
}));

vi.mock("../../game/sessionCleanup.ts", () => ({ clearPromptOverlayState: vi.fn() }));

vi.mock("../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => vi.fn() }));

// `game/dispatch.ts` runs a module-level `captureSnapshot()` that touches
// `document` at import, before happy-dom is ready. Same mock, same reason, as
// the sibling suite.
vi.mock("../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchResolveAll: vi.fn(),
  processRemoteUpdate: vi.fn(),
  restoreGameState: vi.fn(),
  currentSnapshot: new Map(),
}));

vi.mock("../../stores/gameStore", async () => {
  const snapshot = (): Record<string, unknown> => ({
    gameState: storeOverrides.gameState,
    gameMode: null,
    waitingFor: storeOverrides.waitingFor,
    gameSessionGeneration: 0,
    pendingUndoId: null,
    gameId: "pod-game-1",
    legalActions: [],
    endContinuousEffectOffers: [],
    autoPassRecommended: false,
    spellCosts: {},
    legalActionsByObject: {},
    activationBlockReasons: {},
    events: [],
    eventHistory: [],
    logHistory: [],
    adapter: null,
    lobbyProgress: null,
  });
  return {
    useGameStore: Object.assign(
      vi.fn((selector: (s: Record<string, unknown>) => unknown) => selector(snapshot())),
      {
        getState: snapshot,
        setState: mockSetGameState,
        // Snapshot-only fixture: no store publications, but subscriptions can be released.
        subscribe: vi.fn(() => vi.fn()),
      },
    ),
    clearGame: vi.fn(),
    hasRemoteHumans: (
      await vi.importActual<typeof import("../../stores/gameStore")>("../../stores/gameStore")
    ).hasRemoteHumans,
    canExportAuthoritativeState: (
      await vi.importActual<typeof import("../../stores/gameStore")>("../../stores/gameStore")
    ).canExportAuthoritativeState,
    seatSource: (
      await vi.importActual<typeof import("../../stores/gameStore")>("../../stores/gameStore")
    ).seatSource,
    loadActiveGame: vi.fn(() => null),
    saveActiveGame: vi.fn(),
    clearActiveGame: vi.fn(),
    loadGame: vi.fn(() => Promise.resolve(null)),
    loadCheckpoints: vi.fn(() => Promise.resolve([])),
  };
});

// SYNCHRONOUS factory, as in the sibling suite: an async one reorders module
// evaluation and the real `dispatch.ts` top-level runs before happy-dom exists.
vi.mock("../../stores/multiplayerStore", () => ({
  useMultiplayerStore: mockUseMultiplayerStore,
  FORMAT_DEFAULTS: new Proxy({}, { get: (_target, key) => ({ format: String(key) }) }),
}));

vi.mock("../../hooks/usePlayerId", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../hooks/usePlayerId")>();
  return {
    ...actual,
    usePlayerId: () => 0,
    usePerspectivePlayerId: () => 0,
    useCanActForWaitingState: () => true,
    waitingPlayer: () => null,
    getPlayerId: () => 0,
  };
});

vi.mock("../../hooks/useIsMobile", () => ({
  useIsMobile: () => false,
  useIsCompactHeight: () => false,
}));

vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => undefined }));
vi.mock("../../hooks/useGameplayPreferencesSync", () => ({
  useGameplayPreferencesSync: () => undefined,
}));
vi.mock("../../hooks/useCardDataMeta", () => ({
  useCardDataMeta: () => null,
  formatRelativeDate: () => "",
}));

vi.mock("../../components/board/BattlefieldBackground", () => ({
  BattlefieldBackground: () => null,
}));
vi.mock("../../components/stack/StackDisplay", () => ({ StackDisplay: () => null }));
vi.mock("../../components/debug/DebugPanel", () => ({ DebugPanel: () => null }));
vi.mock("../../components/hud/HUD", () => ({ HUD: () => null }));
vi.mock("../../components/board/GameBoard", () => ({ GameBoard: () => null }));
vi.mock("../../components/hud/PlayerHud", () => ({ PlayerHud: () => null }));
vi.mock("../../components/modal/EngineLostModal", () => ({ EngineLostModal: () => null }));
vi.mock("../../components/modal/CardDataMissingModal", () => ({
  CardDataMissingModal: () => null,
}));
vi.mock("../../components/modal/ChoiceModal", () => ({ ChoiceModal: () => null }));
vi.mock("../../components/multiplayer/ConcedeDialog", () => ({ ConcedeDialog: () => null }));
vi.mock("../../components/chrome/GameMenu", () => ({
  GameMenu: () => <button type="button">Game menu</button>,
}));

vi.mock("../../stores/draftStore", () => ({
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
vi.mock("../../services/quickDraftPersistence", () => ({
  loadActiveQuickDraft: vi.fn(() => null),
  saveQuickDraftRun: vi.fn(),
  deleteQuickDraftRun: vi.fn(),
}));
vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/draft-adapter")>()),
  createDraftAdapter: vi.fn(),
}));

// ── Router harness ───────────────────────────────────────────────────────────

const GAME1_ID = "pod-game-1";
const GAME1_URL = `/game/${GAME1_ID}?mode=local`;
const GAME2_ID = "second-game";
const GAME2_URL = `/game/${GAME2_ID}?mode=local`;
const REASON = "The saved game could not be read.";
const SECOND_REASON = "Could not restore saved game: the save is incompatible.";

function HomeScreen() {
  const navigate = useNavigate();
  return (
    <div data-testid="home-screen">
      <h1>Home</h1>
      <button type="button" onClick={() => navigate(GAME1_URL)}>Resume game 1</button>
      <button type="button" onClick={() => navigate(GAME2_URL)}>Resume game 2</button>
    </div>
  );
}

// Stands in for GameSetupPage, reading the reason from the current entry as the
// page does. That the real page shows and clears it per entry is proven in
// e2e/p2pSettlement.spec.ts, not here.
function SetupScreen() {
  const location = useLocation();
  const setupError = (location.state as { setupError?: string } | null)?.setupError ?? "";
  return <div data-testid="setup-screen">{setupError}</div>;
}

function RouterLayout() {
  const location = useLocation();
  const navigationType = useNavigationType();
  const setupError = (location.state as { setupError?: string } | null)?.setupError ?? "";
  return (
    <>
      <div
        data-testid="probe"
        data-pathname={location.pathname}
        data-key={location.key}
        data-navigation-type={navigationType}
        data-setup-error={setupError}
      />
      <Outlet />
    </>
  );
}

const routes: RouteObject[] = [
  {
    element: <RouterLayout />,
    children: [
      { path: "/", element: <HomeScreen /> },
      { path: "/game/:id", element: <GamePage /> },
      { path: "/setup", element: <SetupScreen /> },
    ],
  },
];

function renderHistory(initialEntries: string[], initialIndex?: number) {
  const router = createMemoryRouter(routes, { initialEntries, initialIndex });
  render(<RouterProvider router={router} useTransitions={false} />);
  return router;
}

function routerState() {
  const probe = screen.getByTestId("probe");
  return {
    pathname: probe.getAttribute("data-pathname") ?? "",
    key: probe.getAttribute("data-key") ?? "",
    navigationType: probe.getAttribute("data-navigation-type") ?? "",
    setupError: probe.getAttribute("data-setup-error") ?? "",
  };
}

async function move(router: DataRouter, delta: number) {
  await act(async () => {
    await router.navigate(delta);
  });
}

async function expectGameScreen(gameId: string) {
  // waitFor + expect: a missing screen must fail as an assertion, not a query error.
  await waitFor(() => expect(screen.queryByRole("button", { name: "Game menu" })).not.toBeNull());
  expect(screen.queryByTestId("setup-screen")).toBeNull();
  expect(screen.queryByTestId("home-screen")).toBeNull();
  const state = routerState();
  expect(state.pathname).toBe(`/game/${gameId}`);
  return state;
}

async function expectSetupScreen(reason: string) {
  await waitFor(() => expect(screen.queryByTestId("setup-screen")).not.toBeNull());
  expect(screen.getByTestId("setup-screen")).toHaveTextContent(reason);
  expect(screen.queryByRole("button", { name: "Game menu" })).toBeNull();
  const state = routerState();
  expect(state.pathname).toBe("/setup");
  expect(state.setupError).toBe(reason);
  return state;
}

async function expectHomeScreen() {
  await waitFor(() => expect(screen.queryByTestId("home-screen")).not.toBeNull());
  expect(screen.queryByRole("button", { name: "Game menu" })).toBeNull();
  expect(screen.queryByTestId("setup-screen")).toBeNull();
  expect(routerState().pathname).toBe("/");
}

async function enterGame(router: DataRouter, delta: number, gameId: string) {
  capturedOnResumeFailed = undefined;
  capturedOnNoDeck = undefined;
  await move(router, delta);
  const state = await expectGameScreen(gameId);
  expect(capturedOnResumeFailed).toBeDefined();
  expect(capturedOnNoDeck).toBeDefined();
  return state;
}

async function clickResume(name: "Resume game 1" | "Resume game 2", gameId: string) {
  const user = userEvent.setup();
  capturedOnResumeFailed = undefined;
  capturedOnNoDeck = undefined;
  await user.click(screen.getByRole("button", { name }));
  const state = await expectGameScreen(gameId);
  expect(capturedOnResumeFailed).toBeDefined();
  expect(capturedOnNoDeck).toBeDefined();
  return state;
}

async function failResume(reason: string) {
  expect(capturedOnResumeFailed).toBeDefined();
  await act(async () => {
    capturedOnResumeFailed!(reason);
  });
  return expectSetupScreen(reason);
}

describe("GamePage — failed resume history", () => {
  beforeEach(() => {
    MotionGlobalConfig.skipAnimations = true;
    capturedOnNoDeck = undefined;
    capturedOnResumeFailed = undefined;
    storeOverrides.gameState = null;
    storeOverrides.waitingFor = null;
    mockMultiplayerState.activePlayerId = 0;
    usePreferencesStore.setState({
      multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true,
    });
    useUiStore.setState({ pendingAbilityChoice: null });
  });

  afterEach(() => {
    MotionGlobalConfig.skipAnimations = false;
    cleanup();
    useMultiplayerDraftStore.getState().reset();
  });

  // Row 1. REVERT-FAILING: make handleResumeFailed always replace (drop
  // `navigationType !== "PUSH"`) and the game entry is gone from history.
  it("row 1: Home Resume pushes the game, then a failed resume pushes setup", async () => {
    const router = renderHistory(["/"]);
    await expectHomeScreen();
    const entry = await clickResume("Resume game 1", GAME1_ID);
    expect(entry.navigationType).toBe("PUSH");

    const setup = await failResume(REASON);
    expect(setup.key).not.toBe(entry.key);

    // History is [/, game, setup*]: two Backs reach Home, two Forwards return.
    await move(router, -1);
    expect((await expectGameScreen(GAME1_ID)).key).toBe(entry.key);
    await move(router, -1);
    await expectHomeScreen();
    await move(router, 1);
    expect((await expectGameScreen(GAME1_ID)).key).toBe(entry.key);
    await move(router, 1);
    const returned = await expectSetupScreen(REASON);
    expect(returned.key).toBe(setup.key);
  });

  // Row 3. REVERT-FAILING: restore the module-level `failedResumeEntries`
  // first-failure push (or always push) and the game entry survives at index 0.
  it("row 3: direct URL enters with POP and replaces its own entry with setup", async () => {
    const router = renderHistory([GAME1_URL]);
    const entry = await expectGameScreen(GAME1_ID);
    expect(entry.navigationType).toBe("POP");
    expect(capturedOnResumeFailed).toBeDefined();

    const setup = await failResume(REASON);
    expect(setup.key).not.toBe(entry.key);

    // No game entry remains on either side of setup.
    await move(router, -1);
    const back = await expectSetupScreen(REASON);
    expect(back.key).toBe(setup.key);
    await move(router, 1);
    const forward = await expectSetupScreen(REASON);
    expect(forward.key).toBe(setup.key);
  });

  // Row 4. REVERT-FAILING: drop the replace on POP (always push) and reloading
  // a pushed game leaves `[ /, game, setup* ]` instead of `[ /, setup* ]`.
  it("row 4: reloading a pushed game enters with POP and replaces the game entry", async () => {
    const router = renderHistory(["/", GAME1_URL], 1);
    const entry = await expectGameScreen(GAME1_ID);
    expect(entry.navigationType).toBe("POP");

    const setup = await failResume(REASON);
    expect(setup.key).not.toBe(entry.key);

    await move(router, -1);
    await expectHomeScreen();
    await move(router, 1);
    expect((await expectSetupScreen(REASON)).key).toBe(setup.key);
  });

  // Row 5. REVERT-FAILING: drop the replace on POP (always push) and Back to
  // the game leaves `[ /, game, setup* ]` instead of replacing the entry.
  it("row 5: Back to the game after row 1 enters with POP and replaces that entry", async () => {
    const router = renderHistory(["/"]);
    await expectHomeScreen();
    await clickResume("Resume game 1", GAME1_ID);
    const firstSetup = await failResume(REASON);

    const entry = await enterGame(router, -1, GAME1_ID);
    expect(entry.navigationType).toBe("POP");
    const replacement = await failResume(REASON);
    expect(replacement.key).not.toBe(entry.key);

    // History is [/, setup*, setup]: Back reaches Home, Forward reaches both setups.
    await move(router, -1);
    await expectHomeScreen();
    await move(router, 1);
    expect((await expectSetupScreen(REASON)).key).toBe(replacement.key);
    await move(router, 1);
    const olderSetup = await expectSetupScreen(REASON);
    expect(olderSetup.key).toBe(firstSetup.key);
    expect(olderSetup.key).not.toBe(replacement.key);
  });

  // Row 6. REVERT-FAILING: drop the replace on POP (always push) and Forward
  // leaves `[ /, game, setup* ]` instead of replacing the game entry.
  it("row 6: Forward to the game enters with POP and replaces the forward entry", async () => {
    const router = renderHistory(["/", GAME1_URL], 0);
    await expectHomeScreen();

    const entry = await enterGame(router, 1, GAME1_ID);
    expect(entry.navigationType).toBe("POP");
    const setup = await failResume(REASON);
    expect(setup.key).not.toBe(entry.key);

    await move(router, -1);
    await expectHomeScreen();
    await move(router, 1);
    expect((await expectSetupScreen(REASON)).key).toBe(setup.key);
  });

  // Row 7. REVERT-FAILING: drop the replace on POP (always push) and the
  // second Back lands on the game entry instead of leaving from setup.
  it("row 7: two Backs after row 1 retry the game, then leave from the replaced entry", async () => {
    const router = renderHistory(["/"]);
    await expectHomeScreen();
    await clickResume("Resume game 1", GAME1_ID);
    await failResume(REASON);

    const entry = await enterGame(router, -1, GAME1_ID);
    expect(entry.navigationType).toBe("POP");
    const replacement = await failResume(REASON);
    expect(replacement.key).not.toBe(entry.key);

    await move(router, 1);
    const olderSetup = await expectSetupScreen(REASON);
    expect(olderSetup.key).not.toBe(replacement.key);
    await move(router, -1);
    expect((await expectSetupScreen(REASON)).key).toBe(replacement.key);
    await move(router, -1);
    await expectHomeScreen();
  });

  // Row 8. REVERT-FAILING: drop the replace on POP (always push) and the
  // second Back returns to the game instead of leaving; the second failure's
  // entry action is POP rather than PUSH.
  it("row 8: failing twice is PUSH then POP, and Back then leaves", async () => {
    const router = renderHistory(["/"]);
    await expectHomeScreen();
    const firstEntry = await clickResume("Resume game 1", GAME1_ID);
    expect(firstEntry.navigationType).toBe("PUSH");
    await failResume(REASON);

    const secondEntry = await enterGame(router, -1, GAME1_ID);
    expect(secondEntry.navigationType).toBe("POP");
    const replacement = await failResume(REASON);
    expect(replacement.key).not.toBe(secondEntry.key);

    await move(router, 1);
    const olderSetup = await expectSetupScreen(REASON);
    expect(olderSetup.key).not.toBe(replacement.key);
    await move(router, -1);
    expect((await expectSetupScreen(REASON)).key).toBe(replacement.key);
    await move(router, -1);
    await expectHomeScreen();
  });

  // Row 9. REVERT-FAILING: make GamePage redirect on mount (or treat Back as a
  // fresh resume failure) and the retried game either shows setup or rewrites
  // the restored game entry.
  it("row 9: Back after row 1 with storage fixed shows the game and no message", async () => {
    const router = renderHistory(["/"]);
    await expectHomeScreen();
    const gameEntry = await clickResume("Resume game 1", GAME1_ID);
    await failResume(REASON);

    // Storage is fixed: the retry succeeds, so onResumeFailed is never called.
    const retried = await enterGame(router, -1, GAME1_ID);
    expect(retried.navigationType).toBe("POP");
    expect(retried.key).toBe(gameEntry.key);
    expect(retried.setupError).toBe("");
    expect(screen.queryByText(REASON)).toBeNull();

    // History is [/, game*, setup]: probe both neighbors and return to game.
    await move(router, -1);
    await expectHomeScreen();
    await move(router, 1);
    const again = await expectGameScreen(GAME1_ID);
    expect(again.key).toBe(gameEntry.key);
    expect(again.setupError).toBe("");
    await move(router, 1);
    await expectSetupScreen(REASON);
    await move(router, -1);
    expect((await expectGameScreen(GAME1_ID)).setupError).toBe("");
  });

  // Row 11. REVERT-FAILING: drop the replace on POP (always push) and the
  // second game's Back leaves the wrong entry.
  it("row 11: a second game opened after a failed one follows its own history", async () => {
    const router = renderHistory(["/"]);
    await expectHomeScreen();

    const first = await clickResume("Resume game 1", GAME1_ID);
    expect(first.navigationType).toBe("PUSH");
    await failResume(REASON);

    // Return to Home and open the second game by its own push.
    await move(router, -2);
    await expectHomeScreen();
    const second = await clickResume("Resume game 2", GAME2_ID);
    expect(second.navigationType).toBe("PUSH");
    const secondSetup = await failResume(SECOND_REASON);

    // The first game's entries were truncated by the second push.
    await move(router, -1);
    expect((await expectGameScreen(GAME2_ID)).key).toBe(second.key);
    await move(router, -1);
    await expectHomeScreen();
    await move(router, 1);
    expect((await expectGameScreen(GAME2_ID)).key).toBe(second.key);
    await move(router, 1);
    expect((await expectSetupScreen(SECOND_REASON)).key).toBe(secondSetup.key);

    // Back retries the second game (POP) and its failure replaces that entry.
    const retry = await enterGame(router, -1, GAME2_ID);
    expect(retry.navigationType).toBe("POP");
    const replacement = await failResume(SECOND_REASON);
    expect(replacement.key).not.toBe(retry.key);
    await move(router, -1);
    await expectHomeScreen();
  });

  // Non-resume setup/deck errors stay on handleNoDeck, which always pushes
  // /setup regardless of the navigation type that entered the game.
  it("onNoDeck(reason) on a POP entry still pushes /setup", async () => {
    const router = renderHistory(["/", GAME1_URL], 0);
    await expectHomeScreen();
    const entry = await enterGame(router, 1, GAME1_ID);
    expect(entry.navigationType).toBe("POP");

    await act(async () => {
      capturedOnNoDeck!(REASON, false);
    });
    await expectSetupScreen(REASON);

    // Push, not replace: Back returns to the game entry, then Home.
    await move(router, -1);
    expect((await expectGameScreen(GAME1_ID)).key).toBe(entry.key);
    await move(router, -1);
    await expectHomeScreen();
  });
});
