import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";
import type { AnimationDefinition, HTMLMotionProps } from "framer-motion";
import type * as Motion from "framer-motion";
import type * as ReactModule from "react";

import type { DerivedViews, GameAction, WaitingFor } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { GamePage } from "../GamePage.tsx";

const { dispatchMock, dealAnimations, reorderGroup } = vi.hoisted(() => ({
  dispatchMock: vi.fn(),
  reorderGroup: { onReorder: undefined as ((order: number[]) => void) | undefined },
  dealAnimations: new Set<() => void>(),
}));

// Keep the real motion elements and DOM. Only hold the deal's completion so
// interaction can be tested deterministically before and after the last card.
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof Motion>();
  // This hoisted mock runs before static React bindings are initialized.
  const { forwardRef, useEffect, useRef } = await vi.importActual<typeof ReactModule>("react");
  function useDealCompletion(props: {
    initial?: unknown;
    onAnimationComplete?: (definition: AnimationDefinition) => void;
  }) {
    const isDeal = typeof props.initial === "object" && props.initial !== null
      && "y" in props.initial && props.initial.y === 80;
    const complete = props.onAnimationComplete;
    const latest = useRef(complete);
    latest.current = complete;
    // Like Framer, a deal plays once per mount: a kept element whose target
    // is unchanged does not play (or complete) again on a later render.
    useEffect(() => {
      if (!isDeal) return;
      const finish = () => latest.current?.({ opacity: 1, y: 0, scale: 1 });
      dealAnimations.add(finish);
      return () => { dealAnimations.delete(finish); };
    }, [isDeal]);
    return isDeal ? undefined : complete;
  }
  const Div = forwardRef<HTMLDivElement, HTMLMotionProps<"div">>((props, ref) => {
    const complete = useDealCompletion(props);
    return <actual.motion.div {...props} ref={ref} onAnimationComplete={complete} />;
  });
  const Button = forwardRef<HTMLButtonElement, HTMLMotionProps<"button">>((props, ref) => {
    const complete = useDealCompletion(props);
    return <actual.motion.button {...props} ref={ref} onAnimationComplete={complete} />;
  });
  return {
    ...actual,
    Reorder: {
      ...actual.Reorder,
      Group: (props: Omit<ReactModule.ComponentProps<typeof actual.Reorder.Group>, "values" | "onReorder"> & {
        values: number[];
        onReorder: (order: number[]) => void;
      }) => {
        reorderGroup.onReorder = props.onReorder;
        return <actual.Reorder.Group {...props} />;
      },
    },
    motion: new Proxy(actual.motion, {
      get(target, key, receiver) {
        if (key === "div") return Div;
        if (key === "button") return Button;
        return Reflect.get(target, key, receiver);
      },
    }),
  };
});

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
  useCardImage: vi.fn(() => ({
    src: "/forest.jpg",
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

// The viewer (seat 0) took one mulligan and now puts a card on the bottom.
const BOTTOM_ONE: WaitingFor = {
  type: "MulliganDecision",
  data: {
    pending: [
      {
        player: 0,
        mulligan_count: 1,
        phase: { type: "BottomCards", count: 1, then: { type: "Keep" } },
      },
    ],
    free_first_mulligan: false,
  },
};

// Two mulligans: two cards go on the bottom.
const BOTTOM_TWO: WaitingFor = {
  type: "MulliganDecision",
  data: {
    pending: [
      {
        player: 0,
        mulligan_count: 2,
        phase: { type: "BottomCards", count: 2, then: { type: "Keep" } },
      },
    ],
    free_first_mulligan: false,
  },
};

function showOpeningHand(waitingFor: WaitingFor, derived?: DerivedViews) {
  const state = gameStateFactory
    .withPlayers(0, 1)
    .waitingFor(waitingFor)
    .build(derived ? { derived } : {});
  act(() => {
    useGameStore.setState({
      gameId: "opening-turn-position",
      gameMode: "online",
      gameState: state,
      waitingFor,
      legalActions: [KEEP, MULLIGAN],
    });
  });
}

function dealOpeningHand(waitingFor: WaitingFor, firstId = 100, count = 7) {
  // Forest's printed text: "({T}: Add {G}.)". No card rules are inferred here.
  const cards = Array.from({ length: count }, (_, index) => gameObjectFactory
    .land().named("Forest").inHand().ownedBy(0).withId(firstId + index).build());
  const state = gameStateFactory
    .withPlayers({ id: 0, hand: cards.map((card) => card.id) }, 1, 2, 3)
    .withObjects(...cards)
    .waitingFor(waitingFor)
    .build();
  act(() => useGameStore.setState({
    gameId: "opening-turn-position",
    gameMode: "online",
    gameState: state,
    waitingFor,
    legalActions: [KEEP, MULLIGAN],
  }));
}

function finishDeal(start = 0, end = dealAnimations.size) {
  act(() => { [...dealAnimations].slice(start, end).forEach((complete) => complete()); });
}

function openingCards() {
  const dialog = screen.queryByRole("dialog");
  expect(dialog).not.toBeNull();
  const images = within(dialog!).queryAllByAltText("Forest");
  expect(images.length).toBeGreaterThan(0);
  return images.flatMap((image) => image.closest<HTMLElement>(".flex-shrink-0") ?? []);
}

function renderGamePage() {
  return render(
    <MemoryRouter initialEntries={["/game/opening-turn-position?mode=join"]}>
      <Routes>
        <Route path="/game/:id" element={<GamePage />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("GamePage opening turn position", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    dealAnimations.clear();
    act(() => {
      useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
      usePreferencesStore.setState({
        multiplayerBoardLayout: "focused",
        multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: 1,
        cardPreviewHoverDelayMs: 0,
      });
      useUiStore.setState({ pendingAbilityChoice: null, enchantmentsDialogPlayer: null, diceRoll: null, inspectedObjectId: null });
    });
  });

  afterEach(() => {
    cleanup();
    act(() => {
      useGameStore.setState({
        gameId: null,
        gameState: null,
        waitingFor: null,
        adapter: null,
        legalActions: [],
      });
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    });
  });

  it("shows the draw position on the opening-hand panel", async () => {
    showOpeningHand(OPEN_ROUND, { viewer_play_draw: "OnTheDraw" });
    renderGamePage();

    expect(await screen.findByText("You're on the draw")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Review your opening hand" })).toBeInTheDocument();
    expect(screen.queryByText("You're on the play")).toBeNull();
  });

  it("shows the play position on the opening-hand panel", async () => {
    showOpeningHand(OPEN_ROUND, { viewer_play_draw: "OnThePlay" });
    renderGamePage();

    expect(await screen.findByText("You're on the play")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Review your opening hand" })).toBeInTheDocument();
    expect(screen.queryByText("You're on the draw")).toBeNull();
  });

  it("shows the viewer's turn number when there is no play/draw position", async () => {
    showOpeningHand(OPEN_ROUND, { viewer_turn_number: 3 });
    renderGamePage();

    expect(await screen.findByText("You take turn 3")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Review your opening hand" })).toBeInTheDocument();
  });

  it("prefers the play/draw position over the turn number", async () => {
    showOpeningHand(OPEN_ROUND, { viewer_play_draw: "OnThePlay", viewer_turn_number: 2 });
    renderGamePage();

    expect(await screen.findByText("You're on the play")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Review your opening hand" })).toBeInTheDocument();
    expect(screen.queryByText(/You take turn/)).toBeNull();
  });

  it("renders no position badge without an engine value", async () => {
    showOpeningHand(OPEN_ROUND);
    renderGamePage();

    expect(
      await screen.findByRole("heading", { name: "Review your opening hand" }),
    ).toBeInTheDocument();
    expect(screen.queryByText(/You're on the/)).toBeNull();
    expect(screen.queryByText(/You take turn/)).toBeNull();
  });

  it("shows the position on the bottom-cards panel too", async () => {
    showOpeningHand(BOTTOM_ONE, { viewer_play_draw: "OnThePlay" });
    renderGamePage();

    expect(await screen.findByText("You're on the play")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Put 1 card on the bottom" })).toBeInTheDocument();
  });

  it("renders Texas Mulligan prompts from engine-provided viewer_mulligan even after a forced opening bottom", async () => {
    const afterForcedBottom: WaitingFor = {
      type: "MulliganDecision",
      data: {
        pending: [{ player: 0, mulligan_count: 1, phase: { type: "Declare" } }],
        free_first_mulligan: false,
      },
    };
    showOpeningHand(afterForcedBottom, {
      viewer_mulligan: {
        kind: "TexasOpening",
        bottom_on_keep: 3,
        next_mulligan_free: false,
        next_hand_size: 5,
      },
    });
    renderGamePage();

    expect(await screen.findByText("Opening Hand · Texas Mulligan")).toBeInTheDocument();
    // The forced bottom makes this mulligan cost two cards, so the prompt leaves that number to the button.
    expect(
      screen.getByText("Keep this hand (you'll put 3 on the bottom) or mulligan for a fresh 7."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Mulligan to 5" })).toBeInTheDocument();
  });

  it("renders the Texas Mulligan eyebrow on the bottom-cards prompt from viewer_mulligan", async () => {
    const texasBottom: WaitingFor = {
      type: "MulliganDecision",
      data: {
        pending: [
          {
            player: 0,
            mulligan_count: 1,
            phase: { type: "BottomCards", count: 3, then: { type: "Keep" } },
          },
        ],
        free_first_mulligan: false,
      },
    };
    showOpeningHand(texasBottom, {
      viewer_mulligan: {
        kind: "TexasOpening",
        bottom_on_keep: 3,
        next_mulligan_free: false,
        next_hand_size: 5,
      },
    });
    renderGamePage();

    expect(await screen.findByText("Texas Mulligan")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Put 3 cards on the bottom" })).toBeInTheDocument();
  });

  describe("opening-hand deal", () => {
    it("keeps review cards inert and footer actions absent until the last card lands", () => {
      dealOpeningHand(OPEN_ROUND);
      renderGamePage();
      const cards = openingCards();
      const dialog = screen.queryByRole("dialog", { name: "Review your opening hand" });
      expect(dialog).not.toBeNull();
      expect(dialog!.hasAttribute("aria-modal")).toBe(false);
      expect(cards[0].closest("[inert]")).not.toBeNull();
      fireEvent.pointerEnter(cards[0], { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(screen.queryByRole("button", { name: "Keep Hand" })).toBeNull();

      expect(dealAnimations.size).toBe(7);
      finishDeal(0, 6);
      expect(screen.queryByRole("button", { name: "Keep Hand" })).toBeNull();
      expect(openingCards()[0].closest("[inert]")).not.toBeNull();
      expect(dispatchMock).not.toHaveBeenCalled();
      finishDeal(6, 7);
      const keep = screen.queryByRole("button", { name: "Keep Hand" });
      expect(keep).not.toBeNull();
      expect(openingCards()[0].closest("[inert]")).toBeNull();
      fireEvent.pointerEnter(openingCards()[0], { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBe(100);
      fireEvent.click(keep!);
      expect(dispatchMock).toHaveBeenCalledWith(KEEP);
    });

    it.each([
      { label: "mulligan", waitingFor: BOTTOM_ONE },
      {
        label: "opening-hand bottom",
        waitingFor: {
          type: "OpeningHandBottomCards",
          data: { pending: [{ player: 0, count: 1 }], reason: { type: "TinyLeadersMultiCommander" } },
        } satisfies WaitingFor,
      },
    ])("locks $label selection and confirmation until dealing finishes", ({ waitingFor }) => {
      dealOpeningHand(waitingFor);
      renderGamePage();
      const cards = openingCards();
      const confirm = screen.queryByRole("button", { name: "Confirm Selection" }) as HTMLButtonElement | null;
      expect(confirm).not.toBeNull();
      expect((cards[0] as HTMLButtonElement).disabled).toBe(true);
      fireEvent.click(cards[0]);
      expect(useUiStore.getState().selectedCardIds).toEqual([]);
      expect(confirm!.disabled).toBe(true);
      fireEvent.pointerEnter(cards[0], { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBeNull();

      expect(dealAnimations.size).toBe(7);
      finishDeal(0, 6);
      expect((openingCards()[0] as HTMLButtonElement).disabled).toBe(true);
      fireEvent.click(openingCards()[0]);
      expect(useUiStore.getState().selectedCardIds).toEqual([]);
      expect(confirm!.disabled).toBe(true);
      fireEvent.click(confirm!);
      expect(dispatchMock).not.toHaveBeenCalled();
      finishDeal(6, 7);
      expect((openingCards()[0] as HTMLButtonElement).disabled).toBe(false);
      fireEvent.click(openingCards()[0]);
      expect(useUiStore.getState().selectedCardIds).toEqual([100]);
      expect(confirm!.disabled).toBe(false);
      fireEvent.click(confirm!);
      expect(dispatchMock).toHaveBeenCalledTimes(1);
    });

    it.each([
      { label: "London mulligan", waitingFor: BOTTOM_TWO },
      {
        label: "forced opening-hand bottom",
        waitingFor: {
          type: "OpeningHandBottomCards",
          data: { pending: [{ player: 0, count: 2 }], reason: { type: "TinyLeadersMultiCommander" } },
        } satisfies WaitingFor,
      },
    ])("submits the dragged $label order without changing capped selection age", ({ waitingFor }) => {
      dealOpeningHand(waitingFor, 100, 3);
      renderGamePage();
      finishDeal();
      const [first, second, third] = openingCards();
      fireEvent.click(first);
      fireEvent.click(second);
      const staleDrag = reorderGroup.onReorder;
      expect(staleDrag).toBeTypeOf("function");
      act(() => staleDrag!([101, 100]));
      expect(first).toHaveTextContent("2");
      expect(second).toHaveTextContent("1");
      expect(useUiStore.getState().selectedCardIds).toEqual([100, 101]);

      const confirm = screen.getByRole("button", { name: "Confirm Selection" });
      fireEvent.click(confirm);
      expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [101, 100] } });

      fireEvent.click(third);
      expect(useUiStore.getState().selectedCardIds).toEqual([101, 102]);
      act(() => staleDrag!([101, 100]));
      fireEvent.click(confirm);
      expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [101, 102] } });

      const moveEarlier = screen.getByRole("button", { name: "Move Forest at position 2 earlier" });
      moveEarlier.focus();
      fireEvent.keyDown(moveEarlier, { key: "ArrowLeft" });
      expect(moveEarlier).toBeDisabled();
      fireEvent.click(confirm);
      expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [102, 101] } });

      fireEvent.click(screen.getByRole("button", { name: "Move Forest at position 1 later" }));
      fireEvent.click(confirm);
      expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [101, 102] } });
    });

    it("excludes the card committed to Serum Powder from the placement order", () => {
      dealOpeningHand({
        type: "MulliganDecision",
        data: {
          free_first_mulligan: false,
          pending: [{
            player: 0, mulligan_count: 2,
            phase: { type: "BottomCards", count: 2, then: { type: "UseSerumPowder", object_id: 101 } },
          }],
        },
      }, 100, 3);
      renderGamePage();
      finishDeal();
      const hand = openingCards();
      expect(hand).toHaveLength(2);
      hand.forEach((card) => fireEvent.click(card));
      expect(useUiStore.getState().selectedCardIds).toEqual([100, 102]);
      const drag = reorderGroup.onReorder;
      expect(drag).toBeTypeOf("function");
      act(() => drag!([102, 100]));
      fireEvent.click(screen.getByRole("button", { name: "Confirm Selection" }));
      expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [102, 100] } });
    });

    it("keeps bottom-card choices unlocked after the dealt hand is reordered", () => {
      dealOpeningHand(BOTTOM_ONE);
      renderGamePage();
      finishDeal();
      expect((openingCards()[0] as HTMLButtonElement).disabled).toBe(false);

      // ReorderHand moves the first card past the second; the last card keeps
      // its place and key, and the bottom-cards prompt stays pending.
      const state = useGameStore.getState().gameState!;
      const reordered = {
        ...state,
        players: state.players.map((player) => player.id === 0
          ? { ...player, hand: [player.hand[1], player.hand[0], ...player.hand.slice(2)] }
          : player),
      };
      act(() => useGameStore.setState({ gameState: reordered }));
      expect(reordered.players.find((player) => player.id === 0)!.hand.at(-1)).toBe(106);

      const cards = openingCards();
      expect((cards[0] as HTMLButtonElement).disabled).toBe(false);
      fireEvent.click(cards[0]);
      expect(useUiStore.getState().selectedCardIds).toEqual([101]);
      const confirm = screen.queryByRole("button", { name: "Confirm Selection" }) as HTMLButtonElement | null;
      expect(confirm!.disabled).toBe(false);
      fireEvent.click(confirm!);
      expect(dispatchMock).toHaveBeenCalledTimes(1);
    });

    it("unlocks bottom-card choices when the last card lands after a landed card moves to the end mid-deal", () => {
      dealOpeningHand(BOTTOM_ONE);
      renderGamePage();
      finishDeal(0, 6);
      expect((openingCards()[0] as HTMLButtonElement).disabled).toBe(true);

      // ReorderHand (CR 402.3) moves the first, already-landed card to the end
      // while card 106 is still dealing; the bottom-cards prompt stays pending.
      const state = useGameStore.getState().gameState!;
      const reordered = {
        ...state,
        players: state.players.map((player) => player.id === 0
          ? { ...player, hand: [...player.hand.slice(1), player.hand[0]] }
          : player),
      };
      act(() => useGameStore.setState({ gameState: reordered }));
      expect(reordered.players.find((player) => player.id === 0)!.hand.at(-1)).toBe(100);
      expect(openingCards().every((card) => (card as HTMLButtonElement).disabled)).toBe(true);
      expect((screen.queryByRole("button", { name: "Confirm Selection" }) as HTMLButtonElement | null)?.disabled).not.toBe(false);

      finishDeal(6, 7);
      const cards = openingCards();
      expect(cards.every((card) => !(card as HTMLButtonElement).disabled)).toBe(true);
      fireEvent.click(cards[0]);
      expect(useUiStore.getState().selectedCardIds).toEqual([101]);
      const confirm = screen.queryByRole("button", { name: "Confirm Selection" }) as HTMLButtonElement | null;
      expect(confirm).not.toBeNull();
      expect(confirm!.disabled).toBe(false);
      fireEvent.click(confirm!);
      expect(dispatchMock).toHaveBeenCalledTimes(1);
    });

    it("locks the bottom-card prompt for a card a sandbox draw adds, until that card lands", () => {
      dealOpeningHand(BOTTOM_ONE);
      renderGamePage();
      finishDeal();
      expect((openingCards()[0] as HTMLButtonElement).disabled).toBe(false);

      // Sandbox Tools → Draw Cards appends a card; the bottom-cards prompt stays pending.
      const state = useGameStore.getState().gameState!;
      const drawn = { ...state.objects[106], id: 107 };
      act(() => useGameStore.setState({ gameState: {
        ...state,
        objects: { ...state.objects, 107: drawn },
        players: state.players.map((player) => player.id === 0
          ? { ...player, hand: [...player.hand, 107] }
          : player),
      } }));
      expect(openingCards()).toHaveLength(8);
      expect(openingCards().every((card) => (card as HTMLButtonElement).disabled)).toBe(true);

      // Only the drawn card deals; the seven kept cards do not play again.
      finishDeal(7, 8);
      const cards = openingCards();
      expect(cards.every((card) => !(card as HTMLButtonElement).disabled)).toBe(true);
      fireEvent.click(cards[0]);
      const confirm = screen.queryByRole("button", { name: "Confirm Selection" }) as HTMLButtonElement | null;
      expect(confirm).not.toBeNull();
      expect(confirm!.disabled).toBe(false);
      fireEvent.click(confirm!);
      expect(dispatchMock).toHaveBeenCalledTimes(1);
    });

    it("relocks the bottom-card prompt when a card leaves and returns under the same id", () => {
      dealOpeningHand(BOTTOM_ONE);
      renderGamePage();
      finishDeal();
      expect(openingCards().every((card) => !(card as HTMLButtonElement).disabled)).toBe(true);
      const unchanged = openingCards().slice(0, 6);

      // The last card left the hand and came back (CR 400.7: a new object under
      // the same id). Both moves arrive in one snapshot: same ids, same order.
      const state = useGameStore.getState().gameState!;
      act(() => useGameStore.setState({ gameState: {
        ...state,
        objects: { ...state.objects, 106: { ...state.objects[106], incarnation: 1 } },
      } }));
      expect(openingCards()).toHaveLength(7);
      expect(openingCards().every((card) => (card as HTMLButtonElement).disabled)).toBe(true);
      // The six unchanged cards keep their elements; only the returned card remounts.
      expect(openingCards().slice(0, 6).every((card, i) => card === unchanged[i])).toBe(true);

      // Only the returned card deals again: its old element unmounted, so its
      // new deal is the last of seven pending completions.
      expect(dealAnimations.size).toBe(7);
      finishDeal(6, 7);
      expect(openingCards().every((card) => !(card as HTMLButtonElement).disabled)).toBe(true);
    });

    it("drops a selected card that leaves the hand, so Confirm cannot submit it", () => {
      dealOpeningHand(BOTTOM_ONE);
      renderGamePage();
      finishDeal();
      fireEvent.click(openingCards()[6]);
      const confirm = () => screen.queryByRole("button", { name: "Confirm Selection" }) as HTMLButtonElement;
      expect(confirm().disabled).toBe(false);

      // Sandbox Tools → Remove Object takes the selected card out of the hand.
      const state = useGameStore.getState().gameState!;
      act(() => useGameStore.setState({ gameState: {
        ...state,
        players: state.players.map((player) => player.id === 0
          ? { ...player, hand: player.hand.filter((id) => id !== 106) }
          : player),
      } }));
      expect(openingCards()).toHaveLength(6);
      expect(screen.queryByText("Selected 0 of 1")).not.toBeNull();
      expect(confirm().disabled).toBe(true);
      fireEvent.click(confirm());
      expect(dispatchMock).not.toHaveBeenCalled();

      fireEvent.click(openingCards()[0]);
      expect(confirm().disabled).toBe(false);
      fireEvent.click(confirm());
      expect(dispatchMock).toHaveBeenCalledTimes(1);
      expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [100] } });
    });

    it("drops a selected card that leaves and returns under the same id, until it is chosen again", () => {
      dealOpeningHand(BOTTOM_ONE);
      renderGamePage();
      finishDeal();
      fireEvent.click(openingCards()[6]);
      const confirm = () => screen.queryByRole("button", { name: "Confirm Selection" }) as HTMLButtonElement;
      expect(confirm().disabled).toBe(false);

      // The selected card left the hand and came back in one snapshot (CR 400.7:
      // a new object under the same id). The choice was for the old object.
      const state = useGameStore.getState().gameState!;
      act(() => useGameStore.setState({ gameState: {
        ...state,
        objects: { ...state.objects, 106: { ...state.objects[106], incarnation: 1 } },
      } }));
      finishDeal(6, 7);
      expect(openingCards().every((card) => !(card as HTMLButtonElement).disabled)).toBe(true);
      expect(screen.queryByText("Selected 0 of 1")).not.toBeNull();
      expect(confirm().disabled).toBe(true);
      fireEvent.click(confirm());
      expect(dispatchMock).not.toHaveBeenCalled();

      fireEvent.click(openingCards()[6]);
      expect(confirm().disabled).toBe(false);
      fireEvent.click(confirm());
      expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [106] } });
    });

    it("keeps a stale selection from before the prompt cleared, without republishing it", () => {
      // A prior overlay left a card selected that is not in this hand.
      act(() => useUiStore.setState({ selectedCardIds: [999] }));
      const published: number[][] = [];
      const unsubscribe = useUiStore.subscribe((state, prev) => {
        if (state.selectedCardIds !== prev.selectedCardIds) published.push([...state.selectedCardIds]);
      });
      try {
        dealOpeningHand(BOTTOM_ONE);
        renderGamePage();
        finishDeal();
      } finally {
        unsubscribe();
      }
      expect(published.length > 0).toBe(true);
      expect(published.some((ids) => ids.includes(999))).toBe(false);
      expect(useUiStore.getState().selectedCardIds).toEqual([]);
    });

    it("keeps an unaffected choice when another selected card returns under the same id", () => {
      dealOpeningHand(BOTTOM_TWO);
      renderGamePage();
      finishDeal();
      fireEvent.click(openingCards()[5]);
      fireEvent.click(openingCards()[6]);
      expect(screen.queryByText("Selected 2 of 2")).not.toBeNull();

      const staleDrag = reorderGroup.onReorder;
      expect(staleDrag).toBeTypeOf("function");
      const state = useGameStore.getState().gameState!;
      act(() => useGameStore.setState({ gameState: {
        ...state,
        objects: { ...state.objects, 106: { ...state.objects[106], incarnation: 1 } },
      } }));
      finishDeal(6, 7);
      expect(screen.queryByText("Selected 1 of 2")).not.toBeNull();
      expect(useUiStore.getState().selectedCardIds).toEqual([105]);

      fireEvent.click(openingCards()[6]);
      expect(useUiStore.getState().selectedCardIds).toEqual([105, 106]);
      // The same id is now selected again, but the old drag was for a different occurrence.
      act(() => staleDrag!([106, 105]));
      const callsBeforeConfirm = dispatchMock.mock.calls.length;
      fireEvent.click(screen.getByRole("button", { name: "Confirm Selection" }));
      expect(dispatchMock).toHaveBeenCalledTimes(callsBeforeConfirm + 1);
      expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [105, 106] } });
      fireEvent.click(openingCards()[6]);
      fireEvent.click(openingCards()[0]);
      fireEvent.click(screen.getByRole("button", { name: "Confirm Selection" }));
      expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [105, 100] } });
    });

    it("re-deals a review hand whose card returns under the same id in the same order", () => {
      dealOpeningHand(OPEN_ROUND);
      renderGamePage();
      finishDeal();
      expect(screen.queryByRole("button", { name: "Keep Hand" })).not.toBeNull();

      const state = useGameStore.getState().gameState!;
      act(() => useGameStore.setState({ gameState: {
        ...state,
        objects: { ...state.objects, 106: { ...state.objects[106], incarnation: 1 } },
      } }));
      expect(screen.queryByRole("button", { name: "Keep Hand" })).toBeNull();
      finishDeal(0, 6);
      expect(screen.queryByRole("button", { name: "Keep Hand" })).toBeNull();
      finishDeal();
      expect(screen.queryByRole("button", { name: "Keep Hand" })).not.toBeNull();
    });

    it("keeps review actions hidden when the hand returns to an earlier order mid-deal", () => {
      dealOpeningHand(OPEN_ROUND);
      renderGamePage();
      finishDeal();
      expect(screen.queryByRole("button", { name: "Keep Hand" })).not.toBeNull();

      const reorder = (hand: (ids: number[]) => number[]) => {
        const state = useGameStore.getState().gameState!;
        act(() => useGameStore.setState({ gameState: {
          ...state,
          players: state.players.map((player) => player.id === 0 ? { ...player, hand: hand(player.hand) } : player),
        } }));
      };
      // A → B (a fresh deal), then back to A before B's last card lands.
      reorder((ids) => [ids[1], ids[0], ...ids.slice(2)]);
      expect(screen.queryByRole("button", { name: "Keep Hand" })).toBeNull();
      finishDeal(0, 6);
      reorder((ids) => [ids[1], ids[0], ...ids.slice(2)]);
      expect(screen.queryByRole("button", { name: "Keep Hand" })).toBeNull();
      expect(openingCards()[0].closest("[inert]")).not.toBeNull();

      finishDeal();
      expect(screen.queryByRole("button", { name: "Keep Hand" })).not.toBeNull();
    });

    it("locks a replacement hand immediately even when its mulligan count is unchanged", () => {
      dealOpeningHand(OPEN_ROUND);
      renderGamePage();
      finishDeal();
      expect(screen.queryByRole("button", { name: "Keep Hand" })).not.toBeNull();
      dealOpeningHand(OPEN_ROUND, 200);
      expect(screen.queryByRole("button", { name: "Keep Hand" })).toBeNull();
      expect(openingCards()[0].closest("[inert]")).not.toBeNull();
      finishDeal();
      expect(screen.queryByRole("button", { name: "Keep Hand" })).not.toBeNull();
    });

    it("unlocks a redraw whose last card was already in the previous hand", () => {
      dealOpeningHand(OPEN_ROUND);
      renderGamePage();
      finishDeal();
      // 94..100: card 100 was dealt first last time and is dealt last now.
      dealOpeningHand(OPEN_ROUND, 94);
      expect(screen.queryByRole("button", { name: "Keep Hand" })).toBeNull();
      finishDeal();
      expect(screen.queryByRole("button", { name: "Keep Hand" })).not.toBeNull();
      expect(openingCards()[0].closest("[inert]")).toBeNull();
    });
  });
});
