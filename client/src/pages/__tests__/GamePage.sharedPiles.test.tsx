import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import type { GameAction, GameState } from "../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildPriorityWaitingFor,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
  buildTriggerTargetSelectionWaitingFor,
  payCostWaitingForFactory,
} from "../../test/factories/gameStateFactory.ts";
import { GamePage } from "../GamePage.tsx";

const { dispatchMock } = vi.hoisted(() => ({ dispatchMock: vi.fn() }));

vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));

vi.mock("../../game/sessionCleanup.ts", () => ({ clearPromptOverlayState: vi.fn() }));
vi.mock("../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => dispatchMock }));
vi.mock("../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchResolveAll: vi.fn(),
  processRemoteUpdate: vi.fn(),
  restoreGameState: vi.fn(),
  currentSnapshot: new Map(),
}));

vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: null, isLoading: false }),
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

function gamePageTree() {
  return (
    <MemoryRouter initialEntries={["/game/shared-piles?mode=join"]}>
      <Routes>
        <Route path="/game/:id" element={<GamePage />} />
      </Routes>
    </MemoryRouter>
  );
}

const SHARED = { shared_piles: { library: 0, graveyard: 0 } };

function seed(
  state: GameState,
  viewerSeat: number,
  legalActionsByObject: Record<string, GameAction[]> = {},
) {
  act(() => {
    useGameStore.setState({
      gameId: "shared-piles",
      gameMode: "online",
      gameState: state,
      waitingFor: state.waiting_for,
      legalActionsByObject,
    });
    useMultiplayerStore.setState({ activePlayerId: viewerSeat, isSpectator: false });
    usePreferencesStore.setState({
      multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true,
    });
    useUiStore.setState({ pendingAbilityChoice: null, enchantmentsDialogPlayer: null });
  });
}

function pileState({
  shared,
  waitingFor = buildPriorityWaitingFor(),
}: {
  shared: boolean;
  waitingFor?: GameState["waiting_for"];
}): GameState {
  const gy0 = buildGameObject({ id: 101, owner: 0, zone: "Graveyard" });
  const gy1 = buildGameObject({ id: 102, owner: 1, zone: "Graveyard" });
  const lib0 = buildGameObject({ id: 11, owner: 0, zone: "Library" });
  const lib1 = buildGameObject({ id: 21, owner: 1, zone: "Library" });
  const ex0 = buildGameObject({ id: 301, owner: 0, zone: "Exile", display_visible_to_viewer: true });
  const ex1 = buildGameObject({ id: 302, owner: 1, zone: "Exile", display_visible_to_viewer: true });
  return buildGameState({
    players: buildPlayers(
      shared
        ? [{ id: 0, graveyard: [101, 102], library: [11, 21] }, { id: 1 }]
        : [{ id: 0, graveyard: [101], library: [11] }, { id: 1, graveyard: [102], library: [21] }],
    ),
    objects: buildObjectMap(gy0, gy1, lib0, lib1, ex0, ex1),
    battlefield: [],
    exile: [301, 302],
    stack: [],
    waiting_for: waitingFor,
    ...(shared ? { derived: SHARED } : {}),
  });
}

const anchors = (attr: string) =>
  [...document.querySelectorAll(`[${attr}]`)].map((el) => el.getAttribute(attr));

function bothGraveyardsPrompt() {
  return buildTargetSelectionWaitingFor({
    data: {
      player: 1,
      pending_cast: buildPendingCast(),
      target_slots: [
        buildTargetSelectionSlot({ legal_targets: [{ Object: 101 }, { Object: 102 }] }),
      ],
      selection: buildTargetSelectionProgress({
        current_legal_targets: [{ Object: 101 }, { Object: 102 }],
      }),
    },
  });
}

function ownGraveyardPrompt() {
  return buildTargetSelectionWaitingFor({
    data: {
      player: 0,
      pending_cast: buildPendingCast(),
      target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Object: 101 }] })],
      selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 101 }] }),
    },
  });
}

/**
 * Faerie Macabre, "Discard this card: Exile up to two target cards from
 * graveyards.": both slots offer a card in each graveyard. At the second slot
 * the engine has recorded 101 for the first and no longer offers it (CR 601.2c).
 */
function twoGraveyardTargetsState(currentSlot: 0 | 1): GameState {
  const firstSlot = [{ Object: 101 }, { Object: 103 }, { Object: 102 }];
  const secondSlot = [{ Object: 103 }, { Object: 102 }];
  const state = pileState({
    shared: false,
    waitingFor: buildTargetSelectionWaitingFor({
      data: {
        player: 0,
        pending_cast: buildPendingCast(),
        target_slots: [
          buildTargetSelectionSlot({ legal_targets: firstSlot, optional: true }),
          buildTargetSelectionSlot({ legal_targets: firstSlot, optional: true }),
        ],
        selection: buildTargetSelectionProgress({
          current_slot: currentSlot,
          selected_slots: currentSlot === 0 ? [] : [{ Object: 101 }],
          current_legal_targets: currentSlot === 0 ? firstSlot : secondSlot,
        }),
      },
    }),
  });
  const secondCard = buildGameObject({ id: 103, owner: 0, zone: "Graveyard" });
  return {
    ...state,
    objects: { ...state.objects, ...buildObjectMap(secondCard) },
    players: state.players.map((player) =>
      player.id === 0 ? { ...player, graveyard: [101, 103] } : player,
    ),
  };
}

/**
 * Seat 0 casts with Teval, Arbiter of Virtue ("Spells you cast have delve.") and
 * 101 and 103 in the graveyard: either can be targeted, and either can then pay
 * generic mana (CR 702.66a).
 */
function tevalState(waitingFor: GameState["waiting_for"]): GameState {
  const state = pileState({ shared: false, waitingFor });
  const fuel = buildGameObject({ id: 103, owner: 0, zone: "Graveyard" });
  return {
    ...state,
    objects: { ...state.objects, ...buildObjectMap(fuel) },
    players: state.players.map((player) =>
      player.id === 0 ? { ...player, graveyard: [101, 103] } : player,
    ),
  };
}

/** Regrowth, "Return target card from your graveyard to your hand." */
function regrowthTargetPrompt() {
  const legalTargets = [{ Object: 101 }, { Object: 103 }];
  return buildTargetSelectionWaitingFor({
    data: {
      player: 0,
      pending_cast: buildPendingCast(),
      target_slots: [buildTargetSelectionSlot({ legal_targets: legalTargets })],
      selection: buildTargetSelectionProgress({ current_legal_targets: legalTargets }),
    },
  });
}

const exileForDelve = (objectId: number): GameAction => ({
  type: "TapForConvoke",
  data: { object_id: objectId, mana_type: "Colorless" },
});

/**
 * Unmake the Graves, "Convoke" and "Return up to two target creature cards from
 * your graveyard to your hand.", at its second target with 101 already chosen.
 */
function unmakeTheGravesSecondTargetPrompt() {
  const slot = buildTargetSelectionSlot({
    legal_targets: [{ Object: 101 }, { Object: 103 }],
    optional: true,
  });
  return buildTargetSelectionWaitingFor({
    data: {
      player: 0,
      pending_cast: buildPendingCast(),
      target_slots: [slot, slot],
      selection: buildTargetSelectionProgress({
        current_slot: 1,
        selected_slots: [{ Object: 101 }],
        current_legal_targets: [{ Object: 103 }],
      }),
    },
  });
}

/**
 * Riftsweeper, "When this creature enters, choose target face-up exiled card.
 * Its owner shuffles it into their library.": seat 0 chooses between two of seat
 * 1's creatures that Swords to Plowshares exiled.
 */
function exilePileState(waitingFor: GameState["waiting_for"]): GameState {
  const state = pileState({ shared: false, waitingFor });
  const secondCard = buildGameObject({
    id: 303, owner: 1, zone: "Exile", display_visible_to_viewer: true,
  });
  return {
    ...state,
    objects: { ...state.objects, ...buildObjectMap(secondCard) },
    exile: [302, 303],
  };
}

function riftsweeperPrompt() {
  const legalTargets = [{ Object: 302 }, { Object: 303 }];
  return buildTriggerTargetSelectionWaitingFor({
    data: {
      player: 0,
      target_slots: [buildTargetSelectionSlot({ legal_targets: legalTargets })],
      selection: buildTargetSelectionProgress({ current_legal_targets: legalTargets }),
    },
  });
}

/**
 * Mystic Sanctuary, "When this land enters untapped, you may put target instant
 * or sorcery card from your graveyard on top of your library.": with a shared
 * graveyard (Dandân), seat 1 may target a card of either owner.
 */
function mysticSanctuaryPrompt() {
  const legalTargets = [{ Object: 101 }, { Object: 102 }];
  return buildTriggerTargetSelectionWaitingFor({
    data: {
      player: 1,
      target_slots: [buildTargetSelectionSlot({ legal_targets: legalTargets })],
      selection: buildTargetSelectionProgress({ current_legal_targets: legalTargets }),
    },
  });
}

/** Clicks a card in the open viewer; the engine answers with `next`. */
function clickViewerCard(objectId: number, next: () => void) {
  dispatchMock.mockImplementationOnce(next);
  const card = screen
    .getByRole("dialog", { name: /Graveyard|Exile/ })
    .querySelector(`button[data-object-id="${objectId}"]`);
  expect(card).not.toBeNull();
  fireEvent.click(card!);
}

const chooseTarget = (objectId: number): GameAction => ({
  type: "ChooseTarget",
  data: { target: { Object: objectId } },
});

function openOwnGraveyard() {
  const pile = document.querySelector('[data-graveyard-pile="0"]')!;
  fireEvent.click(pile);
}

function sacrificeCostPrompt() {
  return payCostWaitingForFactory.build({
    data: { player: 0, kind: { type: "Sacrifice" }, choices: [401], count: 1, min_count: 1 },
  });
}

/** The state after the graveyard target is chosen: a Saproling waits to be sacrificed. */
function sacrificeCostState(): GameState {
  const state = pileState({ shared: false, waitingFor: sacrificeCostPrompt() });
  const saproling = buildGameObject({ id: 401, owner: 0, zone: "Battlefield", name: "Saproling" });
  return {
    ...state,
    objects: { ...state.objects, ...buildObjectMap(saproling) },
    battlefield: [401],
  };
}

describe("GamePage shared piles", () => {
  afterEach(() => {
    cleanup();
    dispatchMock.mockReset();
    act(() => {
      useGameStore.setState({ gameId: null, gameState: null, waitingFor: null, adapter: null });
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    });
  });

  it.each([0, 1])("renders the shared library and graveyard once, for viewer seat %i", (seat) => {
    seed(pileState({ shared: true }), seat);
    render(gamePageTree());

    expect(anchors("data-library-pile")).toEqual(["0"]);
    expect(anchors("data-graveyard-pile")).toEqual(["0"]);
    // Exile stays per seat: one pile each.
    expect(anchors("data-exile-pile").sort()).toEqual(["0", "1"]);
  });

  it("renders each seat's own library and graveyard when nothing is shared", () => {
    seed(pileState({ shared: false }), 0);
    render(gamePageTree());

    expect(anchors("data-library-pile").sort()).toEqual(["0", "1"]);
    expect(anchors("data-graveyard-pile").sort()).toEqual(["0", "1"]);
  });

  it("opens one graveyard viewer for a prompt over a shared graveyard's cards of both owners", async () => {
    const prompt = bothGraveyardsPrompt();
    seed(pileState({ shared: true, waitingFor: prompt }), 1);
    render(gamePageTree());

    expect(await screen.findByRole("dialog", { name: /Graveyard/ })).toBeInTheDocument();
  });

  it("closes a shared graveyard the non-holding seat reopened by hand once its target is chosen", async () => {
    seed(pileState({ shared: true, waitingFor: mysticSanctuaryPrompt() }), 1);
    render(gamePageTree());
    const opened = await screen.findByRole("dialog", { name: /Graveyard/ });

    fireEvent.click(within(opened).getByRole("button", { name: /close/i }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: /Graveyard/ })).not.toBeInTheDocument(),
    );
    // The engine stores the shared pile with seat 0; seat 1 opens it.
    fireEvent.click(document.querySelector('[data-graveyard-pile="0"]')!);
    expect(await screen.findByRole("dialog", { name: /Graveyard/ })).toBeInTheDocument();

    clickViewerCard(101, () =>
      seed(
        pileState({ shared: true, waitingFor: buildPriorityWaitingFor({ data: { player: 1 } }) }),
        1,
      ),
    );

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith(chooseTarget(101));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: /Graveyard/ })).not.toBeInTheDocument(),
    );
  });

  it("leaves a prompt over two seats' own graveyards for the player to choose", () => {
    const prompt = bothGraveyardsPrompt();
    seed(pileState({ shared: false, waitingFor: prompt }), 1);
    render(gamePageTree());

    expect(screen.queryByRole("dialog", { name: /Graveyard/ })).not.toBeInTheDocument();
    // Reach-guard: the prompt itself rendered.
    expect(screen.getByText("Choose a target")).toBeInTheDocument();
  });

  it("closes the graveyard viewer when its target is chosen and a sacrifice cost follows", async () => {
    seed(pileState({ shared: false, waitingFor: ownGraveyardPrompt() }), 0);
    render(gamePageTree());
    expect(await screen.findByRole("dialog", { name: /Graveyard/ })).toBeInTheDocument();

    seed(sacrificeCostState(), 0);

    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: /Graveyard/ })).not.toBeInTheDocument(),
    );
    expect(screen.getByText("Sacrifice 1 permanent")).toBeInTheDocument();
  });

  it("keeps a graveyard opened by hand open while the next target may come from it", async () => {
    // Both graveyards are offered, so nothing auto-opens: a viewer closed here
    // would stay closed instead of being reopened by the single-pile auto-open.
    seed(twoGraveyardTargetsState(0), 0);
    render(gamePageTree());
    expect(screen.queryByRole("dialog", { name: /Graveyard/ })).not.toBeInTheDocument();
    openOwnGraveyard();
    const viewer = await screen.findByRole("dialog", { name: /Graveyard/ });

    clickViewerCard(101, () => seed(twoGraveyardTargetsState(1), 0));

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith(chooseTarget(101));
    // The same viewer, not one reopened: the second slot is live, so 101 is no
    // longer offered but 103 is.
    expect(screen.getByRole("dialog", { name: /Graveyard/ })).toBe(viewer);
    expect(viewer.querySelector('button[data-object-id="101"]')).toBeNull();
    expect(viewer.querySelector('button[data-object-id="103"]')).not.toBeNull();
  });

  it("keeps the graveyard viewer open for delve payment, and closes it once the spell is paid for", async () => {
    seed(tevalState(regrowthTargetPrompt()), 0);
    render(gamePageTree());
    const viewer = await screen.findByRole("dialog", { name: /Graveyard/ });

    const payment = tevalState(
      buildManaPaymentWaitingFor({ data: { player: 0, convoke_mode: "Delve" } }),
    );
    clickViewerCard(101, () =>
      seed(payment, 0, { 101: [exileForDelve(101)], 103: [exileForDelve(103)] }),
    );
    expect(dispatchMock).toHaveBeenLastCalledWith(chooseTarget(101));
    expect(screen.getByRole("dialog", { name: /Graveyard/ })).toBe(viewer);

    // The engine keeps offering the unselected card until the cost is paid.
    clickViewerCard(103, () => seed(payment, 0, { 101: [exileForDelve(101)] }));
    expect(dispatchMock).toHaveBeenLastCalledWith(exileForDelve(103));
    expect(screen.getByRole("dialog", { name: /Graveyard/ })).toBe(viewer);

    seed(tevalState(buildPriorityWaitingFor()), 0);
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: /Graveyard/ })).not.toBeInTheDocument(),
    );
  });

  it("keeps the graveyard viewer open for delve payment when the spell also has convoke", async () => {
    seed(tevalState(unmakeTheGravesSecondTargetPrompt()), 0);
    render(gamePageTree());
    const viewer = await screen.findByRole("dialog", { name: /Graveyard/ });

    // With Teval, the engine reports convoke's mode and still offers delve.
    const payment = tevalState(
      buildManaPaymentWaitingFor({ data: { player: 0, convoke_mode: "Convoke" } }),
    );
    clickViewerCard(103, () =>
      seed(payment, 0, { 101: [exileForDelve(101)], 103: [exileForDelve(103)] }),
    );
    expect(dispatchMock).toHaveBeenLastCalledWith(chooseTarget(103));
    expect(screen.getByRole("dialog", { name: /Graveyard/ })).toBe(viewer);

    clickViewerCard(101, () => seed(payment, 0, { 103: [exileForDelve(103)] }));
    expect(dispatchMock).toHaveBeenLastCalledWith(exileForDelve(101));
  });

  // "Convoke" is the mode of a spell with convoke and delve (Unmake the Graves
  // with Teval): its delve payment is offered there too.
  it.each(["Delve", "Convoke"] as const)("glows the graveyard for delve payment in %s mode without opening the viewer", (mode) => {
    const payment = tevalState(
      buildManaPaymentWaitingFor({ data: { player: 0, convoke_mode: mode } }),
    );
    seed(payment, 0, {
      103: [exileForDelve(103)],
    });
    render(gamePageTree());

    expect(document.querySelector('[data-graveyard-pile="0"]')).toHaveClass("ring-2");
    expect(screen.queryByRole("dialog", { name: /Graveyard/ })).not.toBeInTheDocument();
  });

  it("closes the exile viewer once its target is chosen", async () => {
    seed(exilePileState(riftsweeperPrompt()), 0);
    render(gamePageTree());
    expect(await screen.findByRole("dialog", { name: /Exile/ })).toBeInTheDocument();

    clickViewerCard(302, () => seed(exilePileState(buildPriorityWaitingFor()), 0));

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith(chooseTarget(302));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: /Exile/ })).not.toBeInTheDocument(),
    );
  });

  it("leaves a graveyard the player is browsing open when an unrelated prompt arrives", async () => {
    seed(pileState({ shared: false }), 0);
    render(gamePageTree());
    openOwnGraveyard();
    expect(await screen.findByRole("dialog", { name: /Graveyard/ })).toBeInTheDocument();

    seed(sacrificeCostState(), 0);

    // Reach-guard: the unrelated prompt itself rendered.
    expect(screen.getByText("Sacrifice 1 permanent")).toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: /Graveyard/ })).toBeInTheDocument();
  });
});
