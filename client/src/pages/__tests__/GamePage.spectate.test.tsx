import { act, cleanup, render, screen } from "@testing-library/react";
import { MotionGlobalConfig } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import type { WaitingFor } from "../../adapter/types.ts";
import { SPECTATOR_PLAYER_ID } from "../../constants/game.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { gameStateFactory, playerFactory } from "../../test/factories/gameStateFactory.ts";
import { GamePage } from "../GamePage.tsx";

/**
 * A watcher has no seat, but display code reads seat 0 for them, so a prompt that only
 * compares seats would show them seat 0's decision. Every case runs twice: watched, and as
 * the seated player 0, who must get the prompt.
 */
vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));
vi.mock("../../game/sessionCleanup.ts", () => ({ clearPromptOverlayState: vi.fn() }));
vi.mock("../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => vi.fn() }));
vi.mock("../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchResolveAll: vi.fn(),
  processRemoteUpdate: vi.fn(),
  restoreGameState: vi.fn(),
  currentSnapshot: new Map(),
}));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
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
vi.mock("../../components/board/GameBoard.tsx", () => ({ GameBoard: () => null }));
vi.mock("../../components/modal/EngineLostModal.tsx", () => ({ EngineLostModal: () => null }));
vi.mock("../../components/modal/CardDataMissingModal.tsx", () => ({
  CardDataMissingModal: () => null,
}));
vi.mock("../../components/multiplayer/ConcedeDialog.tsx", () => ({ ConcedeDialog: () => null }));
vi.mock("../../components/chrome/GameMenu.tsx", () => ({
  GameMenu: ({ watching }: { watching?: boolean }) => <div data-testid="menu" data-watching={String(watching)} />,
}));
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

const SIDEBOARDING: WaitingFor = {
  type: "BetweenGamesSideboard",
  data: {
    player: 0,
    game_number: 2,
    score: { p0_wins: 0, p1_wins: 1, draws: 0 },
    min_main_deck_size: 60,
    max_sideboard_size: 15,
  },
};

const ATTACK_TARGET: WaitingFor = {
  type: "EntryAttackTargetChoice",
  data: { player: 0, object_id: 7, valid_targets: [{ type: "Player", data: 1 }, { type: "Planeswalker", data: 8 }] },
};

const PROMPTS: { name: string; waitingFor: WaitingFor; shows: RegExp }[] = [
  {
    name: "the companion question",
    waitingFor: {
      type: "CompanionReveal",
      data: {
        player: 0,
        eligible_companions: [{ name: "Jegantha, the Wellspring", source: { type: "Sideboard", data: { index: 0 } } }],
      },
    },
    shows: /Reveal Companion\?/,
  },
  {
    name: "the mulligan decision",
    waitingFor: {
      type: "MulliganDecision",
      data: { pending: [{ player: 0, mulligan_count: 0, phase: { type: "Declare" } }], free_first_mulligan: false },
    },
    shows: /Keep Hand/,
  },
  {
    name: "the cards to put back after a mulligan",
    waitingFor: {
      type: "MulliganDecision",
      data: {
        pending: [{ player: 0, mulligan_count: 1, phase: { type: "BottomCards", count: 1, then: { type: "Keep" } } }],
        free_first_mulligan: false,
      },
    },
    shows: /Put 1 card on the bottom/,
  },
  {
    // Seat 0 is done and waits for seat 1: a cover over the whole board.
    name: "the cover while another player decides",
    waitingFor: {
      type: "MulliganDecision",
      data: { pending: [{ player: 1, mulligan_count: 0, phase: { type: "Declare" } }], free_first_mulligan: false },
    },
    shows: /Opponent is deciding/,
  },
  {
    name: "the opening-hand cards to put back",
    waitingFor: {
      type: "OpeningHandBottomCards",
      data: { pending: [{ player: 0, count: 1 }], reason: { type: "TinyLeadersMultiCommander" } },
    },
    shows: /Put 1 card on the bottom/,
  },
  { name: "sideboarding between games", waitingFor: SIDEBOARDING, shows: /Sideboarding/ },
  {
    // Another cover over the whole board.
    name: "the cover while another player chooses who starts",
    waitingFor: { type: "ChooseStartingPlayer", data: { player: 1, candidates: [0, 1] } },
    shows: /is choosing who plays first/,
  },
  { name: "the attack target of a creature that enters attacking", waitingFor: ATTACK_TARGET, shows: /Choose What It Attacks/ },
  {
    name: "the cards to meld",
    waitingFor: {
      type: "MeldPairChoice",
      data: {
        player: 0,
        choices: [{
          source_id: 7,
          partner_id: 8,
          controller: 0,
          expected_source: "Mishra, Claimed by Gix",
          expected_partner: "Phyrexian Dragon Engine",
          result: "Mishra, Lost to Phyrexia",
          entry: { type: "TappedAndAttacking", data: { destination: { type: "AnyDefender" } } },
        }],
      },
    },
    shows: /Choose Cards to Meld/,
  },
];

function showGame(route: "join" | "spectate", waitingFor: WaitingFor) {
  const inHand = gameObjectFactory.creature().withId(7).named("Grizzly Bears").inHand().build();
  // The server hides the hand from a watcher.
  const card = route === "spectate"
    ? { ...inHand, name: "Hidden Card", face_down: true, display_visible_to_viewer: false }
    : inHand;
  const gameState = {
    ...gameStateFactory
      .withPlayers(playerFactory.withId(0).withHand(7).build(), 1)
      .withObjects(card)
      .waitingFor(waitingFor)
      .build(),
    deck_pools: [0, 1].map((player) => ({
      player,
      registered_main: [{ card: { name: "Forest" }, count: 60 }],
      registered_sideboard: [],
      current_main: [{ card: { name: "Forest" }, count: 60 }],
      current_sideboard: [],
    })),
  };
  act(() => {
    useGameStore.setState({
      gameId: "watched",
      gameMode: route === "spectate" ? "spectate" : "online",
      gameState,
      waitingFor,
      legalActions: [],
    });
  });
  render(
    <MemoryRouter initialEntries={[`/game/watched?mode=${route}&code=GAME01`]}>
      <Routes>
        <Route path="/game/:id" element={<GamePage />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("GamePage watching a game", () => {
  beforeEach(() => {
    MotionGlobalConfig.skipAnimations = true;
    act(() => {
      usePreferencesStore.setState({
        multiplayerBoardLayout: "focused",
        multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: 0,
      });
    });
  });

  afterEach(() => {
    cleanup();
    MotionGlobalConfig.skipAnimations = false;
    act(() => {
      useGameStore.setState({ gameId: null, gameMode: null, gameState: null, waitingFor: null, adapter: null, legalActions: [] });
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
      usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    });
  });

  it.each(PROMPTS)("shows seat 0 $name", async ({ waitingFor, shows }) => {
    act(() => useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false }));
    showGame("join", waitingFor);

    expect((await screen.findAllByText(shows)).length).toBeGreaterThan(0);
  });

  it.each(PROMPTS)("does not show a watcher $name", async ({ waitingFor, shows }) => {
    act(() => useMultiplayerStore.setState({ activePlayerId: SPECTATOR_PLAYER_ID, isSpectator: true }));
    showGame("spectate", waitingFor);

    // The page is up.
    await screen.findByTestId("menu");
    expect(screen.queryAllByText(shows)).toHaveLength(0);
  });

  it("does not show a player another player's attack target choice", async () => {
    act(() => useMultiplayerStore.setState({ activePlayerId: 1, isSpectator: false }));
    showGame("join", ATTACK_TARGET);

    await screen.findByTestId("menu");
    expect(screen.queryAllByText(/Choose What It Attacks/)).toHaveLength(0);
  });

  it.each([
    { who: "a watcher", route: "spectate", seat: SPECTATOR_PLAYER_ID, watching: "true" },
    { who: "a player", route: "join", seat: 0, watching: "false" },
  ] as const)("tells the menu whether $who is watching", async ({ route, seat, watching }) => {
    act(() => useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: seat === SPECTATOR_PLAYER_ID }));
    showGame(route, SIDEBOARDING);

    expect(await screen.findByTestId("menu")).toHaveAttribute("data-watching", watching);
  });

  // The life line compares "You" with "Opponent"; a watcher is neither.
  it.each([
    { who: "a player", route: "join", seat: 0, lines: 1 },
    { who: "a watcher", route: "spectate", seat: SPECTATOR_PLAYER_ID, lines: 0 },
  ] as const)("shows $who the final life totals as You and Opponent $lines times", async ({ route, seat, lines }) => {
    act(() => useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: seat === SPECTATOR_PLAYER_ID }));
    showGame(route, { type: "GameOver", data: { winner: 1 } });

    // The results are up, for both.
    expect(await screen.findByText(/^Turns: /)).toBeInTheDocument();
    expect(screen.queryAllByText(/^You:/)).toHaveLength(lines);
  });

  // `isSpectator` is also set for a knocked-out player, who still plays the next game.
  it("still lets a knocked-out player sideboard for the next game", async () => {
    act(() => useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: true }));
    showGame("join", SIDEBOARDING);

    expect((await screen.findAllByText(/Sideboarding/)).length).toBeGreaterThan(0);
  });
});
