import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MotionGlobalConfig } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import type { CombatState, GameObject, MeldSelection, WaitingFor } from "../../adapter/types.ts";
import { SPECTATOR_PLAYER_ID } from "../../constants/game.ts";
import { dispatchAction } from "../../game/dispatch.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildFormatConfig, gameStateFactory, playerFactory } from "../../test/factories/gameStateFactory.ts";
import { GamePage } from "../GamePage.tsx";

/**
 * A watcher has no seat, but display code reads seat 0 for them, so a prompt that only
 * compares seats would show them seat 0's decision. Exercise the watcher and the seated views.
 */
vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));
vi.mock("../../game/sessionCleanup.ts", () => ({ clearPromptOverlayState: vi.fn() }));
vi.mock("../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(async () => {}),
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
// Happy DOM recursively resolves the melded size variables against the child
// rebinding. These prompt tests need the real permanent, but no size scaling.
vi.mock("../../components/board/MeldedCardFrame.tsx", () => ({
  MeldedCardFrame: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));
vi.mock("../../components/stack/StackDisplay.tsx", () => ({ StackDisplay: () => null }));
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

const MELD_ATTACK_TARGETS = [{ type: "Player", data: 1 }, { type: "Planeswalker", data: 8 }] satisfies
  Extract<WaitingFor, { type: "MeldAttackTargetChoice" }>["data"]["valid_targets"];
const MELD_PAIR: MeldSelection = {
  source_id: 7,
  partner_id: 9,
  controller: 0,
  expected_source: "Mishra, Claimed by Gix",
  expected_partner: "Phyrexian Dragon Engine",
  result: "Mishra, Lost to Phyrexia",
  entry: { type: "TappedAndAttacking", data: { destination: { type: "AnyDefender" } } },
};
const MELD_PROMPTS = [
  {
    name: "Ragavan's attack target",
    waitingFor: {
      type: "EntryAttackTargetChoice",
      data: {
        player: 0, object_id: 7, purpose: { type: "EnterAttacking" },
        valid_targets: [{ type: "Player", data: 1 }, { type: "Player", data: 2 }],
      },
    },
    shows: /Choose What It Attacks/,
  },
  {
    name: "the attack target of the melded creature",
    waitingFor: { type: "MeldAttackTargetChoice", data: { player: 0, context: MELD_PAIR, valid_targets: MELD_ATTACK_TARGETS } },
    shows: /Choose What It Attacks/,
  },
  {
    name: "the cards to meld",
    waitingFor: { type: "MeldPairChoice", data: { player: 0, choices: [MELD_PAIR, { ...MELD_PAIR, partner_id: 10 }] } },
    shows: /Choose Cards to Meld/,
  },
] satisfies { name: string; waitingFor: WaitingFor; shows: RegExp }[];

const COMPANION = "Kaheera, the Orphanguard";

const PROMPTS: { name: string; waitingFor: WaitingFor; shows: RegExp }[] = [
  {
    name: "the companion question",
    waitingFor: {
      type: "CompanionReveal",
      data: {
        player: 0,
        eligible_companions: [{ name: COMPANION, source: { type: "Sideboard", data: { index: 0 } } }],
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
  ...MELD_PROMPTS,
];

function combatObjects(type: WaitingFor["type"]): GameObject[] {
  const basicLands = (owner: number, startId: number, names: string[], turns: number[], tappedCount = 0) =>
    names.map((name, index) => gameObjectFactory.withId(startId + index).land().named(name).ownedBy(owner).build({
      card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
      entered_battlefield_turn: turns[index],
      tapped: index < tappedCount,
    }));
  const gideon = gameObjectFactory.withId(8).ownedBy(1).named("Gideon, Ally of Zendikar")
    .legendary().withCost(["White", "White"], 2).colored("White").build({
      card_types: { supertypes: ["Legendary"], core_types: ["Planeswalker"], subtypes: ["Gideon"] },
      loyalty: 4, entered_battlefield_turn: 8,
    });
  const dragon = (id: number) => gameObjectFactory.creature(2, 2).withId(id).named(MELD_PAIR.expected_partner)
    .withCost([], 3).build({
      card_id: 9,
      keywords: ["DoubleStrike", { Unearth: { type: "Cost", shards: ["Red", "Red"], generic: 3 } }],
      base_keywords: ["DoubleStrike", { Unearth: { type: "Cost", shards: ["Red", "Red"], generic: 3 } }],
      card_types: { supertypes: [], core_types: ["Artifact", "Creature"], subtypes: ["Phyrexian", "Dragon"] },
    });
  if (type === "MeldPairChoice") {
    // Turn 11: Dragon Engine (turn 5), Mishra (turn 7) and Dragon Engine (turn 9) all attack.
    const mishra = gameObjectFactory.creature(3, 5).withId(7).named(MELD_PAIR.expected_source).tapped()
      .withCost(["Black", "Red"], 2).colored("Black", "Red").build({
        card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Phyrexian", "Human", "Artificer"] },
        entered_battlefield_turn: 7,
      });
    return [
      mishra,
      { ...dragon(9), tapped: true, entered_battlefield_turn: 5 },
      { ...dragon(10), tapped: true, entered_battlefield_turn: 9 },
      ...basicLands(0, 20, ["Swamp", "Swamp", "Mountain", "Mountain", "Swamp", "Mountain"], [1, 3, 5, 7, 9, 11]),
    ];
  }
  if (type === "MeldAttackTargetChoice") {
    // Turn 9: Dragon Engine (turn 5) and Mishra (turn 7) attacked and melded; Gideon has been on the board since turn 8.
    const result = gameObjectFactory.creature(9, 9).withId(7).named(MELD_PAIR.result).tapped()
      .melded([7, 9]).colored("Black", "Red").build({
        card_types: { supertypes: ["Legendary"], core_types: ["Artifact", "Creature"], subtypes: ["Phyrexian", "Artificer"] },
        entered_battlefield_turn: 9,
      });
    return [
      result,
      gideon,
      { ...dragon(9), entered_battlefield_turn: 5 },
      ...basicLands(0, 20, ["Swamp", "Swamp", "Mountain", "Mountain", "Mountain"], [1, 3, 5, 7, 9]),
      ...basicLands(1, 30, ["Plains", "Plains", "Plains", "Plains"], [2, 4, 6, 8], 4),
    ];
  }
  if (type === "EntryAttackTargetChoice") {
    // Three players, turn 7: Kari Zev (cast on turn 4) attacks; its trigger has put Ragavan onto the battlefield.
    const ragavan = gameObjectFactory.creature(2, 1).withId(7).named("Ragavan").tapped().colored("Red").build({
      card_id: 0, is_token: true, display_source: "Token", entered_battlefield_turn: 7,
      card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Monkey"] },
    });
    const kari = gameObjectFactory.creature(1, 3).withId(9).named("Kari Zev, Skyship Raider").tapped()
      .withCost(["Red"], 1).colored("Red").build({
        card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Human", "Pirate"] },
        keywords: ["FirstStrike", "Menace"], base_keywords: ["FirstStrike", "Menace"],
        entered_battlefield_turn: 4,
      });
    return [ragavan, kari, ...basicLands(0, 20, ["Mountain", "Mountain"], [1, 4])];
  }
  return [];
}

function showGame(route: "join" | "spectate", prompt: WaitingFor) {
  const viewer = route === "spectate" ? SPECTATOR_PLAYER_ID : useMultiplayerStore.getState().activePlayerId;
  const permanents = combatObjects(prompt.type);
  const attackingIds = prompt.type === "MeldPairChoice" ? [7, 9, 10] : prompt.type === "EntryAttackTargetChoice" ? [9] : [];
  const combat: CombatState | null = permanents.length > 0 ? {
    attackers: attackingIds.map((object_id) => ({ object_id, defending_player: 1, attack_target: { type: "Player", data: 1 } })),
    blocker_assignments: {},
    blocker_to_attacker: {},
    blockers_declared_by: [],
    pending_blocker_declaration_events: [],
    damage_assignments: {},
    first_strike_done: false,
    damage_step_index: null,
    pending_damage: [],
    regular_damage_done: false,
  } : null;
  const tiny = prompt.type === "OpeningHandBottomCards";
  const dealt = prompt.type === "MulliganDecision" || tiny;
  const position = prompt.type === "MeldPairChoice"
    ? { turn: 11, life: [23, 17], hands: [3, 12] }
    : prompt.type === "MeldAttackTargetChoice"
    ? { turn: 9, life: [22, 18], hands: [4, 6] }
    : prompt.type === "EntryAttackTargetChoice"
    ? { turn: 7, life: [20, 20, 20], hands: [7, 9, 9] }
    : null;
  const threeSeats = prompt.type === "EntryAttackTargetChoice";
  const seats = threeSeats ? [0, 1, 2] : [0, 1];
  const lands = seats.map((player) => tiny ? (player === 0 ? "Mountain" : "Plains") : "Forest");
  const commanders = tiny ? [
    gameObjectFactory.commander().creature(0, 1).withId(7).named("Rograkh, Son of Rohgahh")
      .withCost([]).colored("Red").build({
        card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Kobold", "Warrior"] },
        keywords: ["FirstStrike", "Menace", "Trample", "Partner"], base_keywords: ["FirstStrike", "Menace", "Trample", "Partner"],
      }),
    gameObjectFactory.commander().creature(1, 1).withId(8).named("Kediss, Emberclaw Familiar")
      .withCost(["Red"], 1).colored("Red").build({
        card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Elemental", "Lizard"] },
        keywords: ["Partner"], base_keywords: ["Partner"],
      }),
    gameObjectFactory.commander().creature(2, 2).withId(9).ownedBy(1).named("Isamaru, Hound of Konda")
      .withCost(["White"]).colored("White").build({
        card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Dog"] },
      }),
  ] : [];
  const deck = seats.map((player) => {
    const size = tiny ? 48 + player : 60 - permanents.filter((card) => card.owner === player && !card.is_token).length;
    const handCount = position ? position.hands[player] : dealt ? 7 : 0;
    return Array.from({ length: size }, (_, index) => {
      const id = 100 + player * 100 + index;
      const inHand = index < handCount;
      const card = gameObjectFactory.withId(id).ownedBy(player);
      if (inHand && viewer === player) {
        return card.inHand().named(lands[player]).build({
          card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [lands[player]] },
          display_visible_to_viewer: true,
        });
      }
      return (inHand ? card.inHand() : card.inLibrary()).named("Hidden Card").build({
        card_id: 0, face_down: true, display_visible_to_viewer: false,
      });
    });
  });
  // The wire shows the offer only to its chooser and deck lists only to the sideboarder.
  const waitingFor = prompt.type === "CompanionReveal" && viewer !== prompt.data.player
    ? { ...prompt, data: { ...prompt.data, eligible_companions: [] } }
    : prompt;
  const gameState = gameStateFactory
    .withPlayers(...deck.map((cards, player) => playerFactory.withId(player).withLife(position?.life[player] ?? 20).build({
      hand: cards.filter((card) => card.zone === "Hand").map((card) => card.id),
      library: cards.filter((card) => card.zone === "Library").map((card) => card.id),
    })))
    .withObjects(...deck.flat(), ...[...permanents, ...commanders].map((card) => ({ ...card, display_visible_to_viewer: true })))
    .waitingFor(waitingFor)
    .build({
      ...(combat && position ? { combat, phase: "DeclareAttackers", turn_number: position.turn, active_player: 0 } : {}),
      ...(prompt.type === "BetweenGamesSideboard" ? {
        match_config: { match_type: "Bo3" },
        match_phase: "BetweenGames",
        match_score: { p0_wins: 0, p1_wins: 1, draws: 0 },
        game_number: 2,
      } : {}),
      ...(prompt.type === "MeldAttackTargetChoice"
        ? { battlefield: permanents.filter((card) => card.id !== 9).map((card) => card.id) }
        : {}),
      ...(tiny ? {
        format_config: buildFormatConfig({
          format: "TinyLeaders", deck_size: { type: "Exactly", data: 50 },
          singleton: true, command_zone: true,
        }),
        command_zone: commanders.map((card) => card.id),
      } : { format_config: buildFormatConfig(threeSeats ? { format: "FreeForAll", max_players: 6 } : { format: "Legacy" }) }),
      deck_pools: seats.map((player) => {
        const main = [{ card: { name: lands[player] }, count: deck[player].length }];
        const sideboard = player === 0 ? [{ card: { name: COMPANION }, count: 1 }] : [];
        const maySeePool = prompt.type === "BetweenGamesSideboard" && prompt.data.player === viewer && viewer === player;
        return {
          player,
          registered_main: maySeePool ? main : [],
          registered_sideboard: maySeePool ? sideboard : [],
          current_main: maySeePool ? main : [],
          current_sideboard: maySeePool ? sideboard : [],
        };
      }),
    });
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

  it("names the token whose attack target is chosen", async () => {
    act(() => useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false }));
    showGame("join", {
      type: "EntryAttackTargetChoice",
      data: {
        player: 0, object_id: 7, purpose: { type: "MustAttack" },
        valid_targets: [{ type: "Player", data: 1 }, { type: "Player", data: 2 }],
      },
    });

    const title = await screen.findByText("Choose What It Attacks");
    const dialog = title.closest<HTMLElement>('[role="dialog"]');
    expect(dialog).not.toBeNull();
    expect(within(dialog!).getByText("Ragavan")).toBeInTheDocument();
  });

  it.each(PROMPTS)("does not show a watcher $name", async ({ waitingFor, shows }) => {
    act(() => useMultiplayerStore.setState({ activePlayerId: SPECTATOR_PLAYER_ID, isSpectator: true }));
    showGame("spectate", waitingFor);

    await screen.findByTestId("menu");
    expect(await screen.findByTestId("player-area-0")).toBeVisible();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByText("Waiting for game...")).not.toBeInTheDocument();
    expect(screen.queryAllByText(shows)).toHaveLength(0);
  });

  it.each(MELD_PROMPTS)("does not show another player $name", async ({ waitingFor, shows }) => {
    act(() => useMultiplayerStore.setState({ activePlayerId: 1, isSpectator: false }));
    showGame("join", waitingFor);

    await screen.findByTestId("menu");
    expect(screen.queryAllByText(shows)).toHaveLength(0);
  });

  it("submits the attack destination the choosing player selects", async () => {
    vi.mocked(dispatchAction).mockClear();
    act(() => useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false }));
    showGame("join", MELD_PROMPTS[0].waitingFor);

    fireEvent.click(await screen.findByRole("button", { name: "Player 2" }));

    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({
      type: "ChooseEntryAttackTarget",
      data: { target: { type: "Player", data: 2 } },
    });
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
