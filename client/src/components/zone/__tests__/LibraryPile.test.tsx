import { useCardImage } from "../../../hooks/useCardImage.ts";
import { sleeveAsset } from "../../../services/sleeves";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  HIDDEN_CARD_NAME,
  type GameAction,
  type GameObject,
} from "../../../adapter/types.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObjectWithCoreTypes, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, buildPriorityWaitingFor } from "../../../test/factories/gameStateFactory.ts";
import { LIBRARY_TOP_PLAYABLE, LIBRARY_TOP_REST, TARGET_MARK_GLIDE } from "../../../viewmodel/boardAffordance.ts";
import { LibraryPile } from "../LibraryPile.tsx";

vi.mock("../../../hooks/useCardImage", () => ({
  useCardBackImage: () => ({ src: "/test-card-back.png", isLoading: false }),
  useCardImage: vi.fn(() => ({ src: null, isLoading: false })),
}));

const dispatchMock = vi.fn(async () => undefined);

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

function makeObject(id: number, name: string): GameObject {
  return buildGameObjectWithCoreTypes(["Artifact"], {
    id,
    card_id: id,
    zone: "Library",
    name,
    mana_cost: { type: "Cost", shards: [], generic: 1 },
    timestamp: 1,
    entered_battlefield_turn: null,
  });
}

function setStore({
  topCardId = 42,
  topCardName = "Sol Ring",
  canPeek,
  actions,
}: {
  topCardId?: number;
  topCardName?: string;
  canPeek: boolean;
  actions: GameAction[];
}) {
  const top = makeObject(topCardId, topCardName);
  top.display_visible_to_viewer = canPeek;
  const gameState = buildGameState({
    active_player: 0,
    objects: buildObjectMap(top),
    players: buildPlayers([
      {
        id: 0,
        library: [topCardId],
        can_look_at_top_of_library: canPeek,
      },
      {
        id: 1,
        can_look_at_top_of_library: false,
      },
    ]),
    battlefield: [],
    exile: [],
    stack: [],
    revealed_cards: [],
    waiting_for: buildPriorityWaitingFor(),
  });

  useGameStore.setState({
    gameState,
    waitingFor: gameState.waiting_for,
    legalActions: actions,
    legalActionsByObject: actions.length > 0 ? { [String(topCardId)]: actions } : {},
    spellCosts: {},
    gameMode: "ai",
  });
  useUiStore.setState({
    inspectedObjectId: null,
    previewSticky: false,
    pendingAbilityChoice: null,
  });
}

function castAction(objectId: number): GameAction {
  return {
    type: "CastSpell",
    data: { object_id: objectId, card_id: objectId, targets: [] },
  };
}

function playLandAction(objectId: number): GameAction {
  return {
    type: "PlayLand",
    data: { object_id: objectId, card_id: objectId },
  };
}

// CR 702.170f: the plot special action Fblthp, Lost on the Range grants to the
// top card — a runtime-granted ability, so it is absent from `abilities`.
function plotAction(objectId: number): GameAction {
  return {
    type: "ActivateAbility",
    data: { source_id: objectId, ability_index: 0 },
  };
}

function setOpponentLibraryTop(
  topCardName: string,
  reveal: {
    revealedCards?: number[];
    displayVisible?: boolean;
    actions?: GameAction[];
  } = {},
) {
  const topCardId = 77;
  const top = makeObject(topCardId, topCardName);
  top.owner = 1;
  top.controller = 1;
  top.display_visible_to_viewer = reveal.displayVisible ?? false;
  const actions = reveal.actions ?? [];
  const gameState = buildGameState({
    active_player: 0,
    objects: buildObjectMap(top),
    players: buildPlayers([
      {
        id: 0,
        can_look_at_top_of_library: false,
      },
      {
        id: 1,
        library: [topCardId],
        can_look_at_top_of_library: false,
      },
    ]),
    battlefield: [],
    exile: [],
    stack: [],
    revealed_cards: reveal.revealedCards ?? [],
    waiting_for: buildPriorityWaitingFor(),
  });

  useGameStore.setState({
    gameState,
    waitingFor: gameState.waiting_for,
    legalActions: actions,
    legalActionsByObject: actions.length > 0 ? { [topCardId]: actions } : {},
    spellCosts: {},
    gameMode: "ai",
  });
}

function setSharedLibrary() {
  const top = makeObject(11, "Sol Ring");
  top.display_visible_to_viewer = true;
  const action = castAction(11);
  const gameState = buildGameState({
    active_player: 0,
    priority_player: 1,
    objects: buildObjectMap(top),
    players: buildPlayers([
      { id: 0, library: [11, 12, 13] },
      { id: 1, library: [] },
    ]),
    battlefield: [],
    exile: [],
    stack: [],
    revealed_cards: [],
    waiting_for: buildPriorityWaitingFor({ data: { player: 1 } }),
    derived: { shared_piles: { library: 0, graveyard: 0 } },
  });
  useGameStore.setState({
    gameState,
    waitingFor: gameState.waiting_for,
    legalActions: [action],
    legalActionsByObject: { "11": [action] },
    spellCosts: {},
    gameMode: "online",
  });
  useMultiplayerStore.setState({ activePlayerId: 1 });
}

describe("LibraryPile shared library", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
  });

  afterEach(() => {
    cleanup();
    useMultiplayerStore.setState({ activePlayerId: null });
  });

  it("renders the holder's pile for the non-holder seat's request", () => {
    setSharedLibrary();
    const { container } = render(<LibraryPile playerId={1} />);
    expect(container.querySelector('[data-library-pile="0"]')).not.toBeNull();
    expect(container.querySelector('[data-library-pile="1"]')).toBeNull();
    expect(container.querySelector("button[data-grouped-ids]")).toHaveAttribute(
      "data-grouped-ids",
      "11",
    );
  });

  it("lets the non-holder seat play from the shared top the engine offers", () => {
    setSharedLibrary();
    render(<LibraryPile playerId={0} />);
    const button = screen.getByRole("button", { name: /play sol ring from top of library/i });
    expect(button).not.toBeDisabled();
    fireEvent.click(button);
    expect(dispatchMock).toHaveBeenCalledWith(expect.objectContaining({ type: "CastSpell" }));
  });
});

describe("LibraryPile play/cast surfacing (#297)", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("keeps the same visible top-card image mounted during a pending refresh", () => {
    setStore({ canPeek: true, actions: [] });
    const mock = vi.mocked(useCardImage);
    const previous = mock.getMockImplementation()!;
    let isLoading = false;
    mock.mockImplementation(() => ({ src: "card.png", isLoading, isRotated: false, isFlip: false }));
    try {
      const { rerender } = render(<LibraryPile playerId={0} />);
      const image = screen.getByRole("img", { name: "Sol Ring" });

      isLoading = true;
      rerender(<LibraryPile playerId={0} />);

      expect(screen.queryByRole("img", { name: "Sol Ring" })).toBe(image);
      expect(image).toHaveAttribute("src", "card.png");
    } finally {
      mock.mockImplementation(previous);
    }
  });

  it("uses the projected library sleeve without reading the hidden top card", () => {
    setStore({ canPeek: false, actions: [] });
    const state = useGameStore.getState().gameState!;
    useGameStore.setState({
      gameState: {
        ...state,
        players: state.players.map((player) =>
          player.id === 0 ? { ...player, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } : player),
      },
    });
    render(<LibraryPile playerId={0} />);
    expect(screen.getByRole("img")).toHaveAttribute("src", sleeveAsset("Panel", "#171e2a"));
  });

  it("turns only an opponent's library back upside down", () => {
    setStore({ canPeek: false, actions: [] });
    const state = useGameStore.getState().gameState!;
    useGameStore.setState({
      gameState: {
        ...state,
        // Both seats hold the same hidden card so each pile renders a back.
        players: state.players.map((player) => ({
          ...player, library: [42], sleeve: { type: "Pattern", pattern: "Orbit", color: "#1b183e" },
        })),
      },
    });
    const { unmount } = render(<LibraryPile playerId={0} />);
    expect(screen.getByRole("img")).not.toHaveClass("rotate-180");
    unmount();
    render(<LibraryPile playerId={1} />);
    expect(screen.getByRole("img")).toHaveClass("rotate-180");
  });

  it("dispatches the CastSpell action when the top card is castable (Mystic Forge)", () => {
    setStore({ canPeek: true, actions: [castAction(42)] });
    render(<LibraryPile playerId={0} />);
    const button = screen.getByRole("button", { name: /play sol ring from top of library/i });
    expect(button).not.toBeDisabled();
    fireEvent.click(button);
    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith(
      expect.objectContaining({ type: "CastSpell" }),
    );
  });

  it("dispatches the PlayLand action when the top card is a playable land (Future Sight)", () => {
    setStore({
      topCardName: "Forest",
      canPeek: true,
      actions: [playLandAction(42)],
    });
    render(<LibraryPile playerId={0} />);
    const button = screen.getByRole("button", { name: /play forest from top of library/i });
    expect(button).not.toBeDisabled();
    fireEvent.click(button);
    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith(
      expect.objectContaining({ type: "PlayLand" }),
    );
  });

  it("dispatches an engine-surfaced plot activation on the top card (Fblthp)", () => {
    setStore({ canPeek: true, actions: [plotAction(42)] });
    render(<LibraryPile playerId={0} />);
    const button = screen.getByRole("button", { name: /activate sol ring from top of library/i });
    expect(button).toHaveAttribute("data-library-top-cast", "true");
    fireEvent.click(button);
    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith(plotAction(42));
  });

  it.each([false, true])(
    "dispatches a runtime plot past the printed ability list with confirmation %s",
    (confirmActivations) => {
      // Sol Ring's one printed ability is a mana ability at index 0; the plot
      // special action granted by Fblthp is appended at index 1, so the engine
      // publishes no ability entry for it and the client keeps auto-dispatch.
      const plot: GameAction = {
        type: "ActivateAbility",
        data: { source_id: 42, ability_index: 1 },
      };
      setStore({ canPeek: true, actions: [plot] });
      useGameStore.getState().gameState!.objects[42].abilities = [{
        kind: "Activated", is_mana_ability: true, cost: { type: "Tap" },
        description: "{T}: Add {C}{C}.",
        effect: { type: "Mana", produced: { type: "Fixed", colors: ["Colorless", "Colorless"] } },
      }] as unknown as GameObject["abilities"];
      usePreferencesStore.setState({ confirmActivations });
      try {
        render(<LibraryPile playerId={0} />);
        fireEvent.click(screen.getByRole("button", { name: /activate sol ring from top of library/i }));
        expect(dispatchMock).toHaveBeenCalledExactlyOnceWith(plot);
        expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
      } finally {
        usePreferencesStore.setState({ confirmActivations: false });
      }
    },
  );

  it("routes multi-action top cards to the ability-choice modal", () => {
    // E.g. Bolas's Citadel: cast normally + cast via PayLife alt-cost would
    // both appear when both options are legal at once.
    const actions = [castAction(42), castAction(42)];
    setStore({ canPeek: true, actions });
    render(<LibraryPile playerId={0} />);
    fireEvent.click(screen.getByRole("button", { name: /play sol ring from top of library/i }));
    // Multi-action path delegates to the shared ability-choice modal — no
    // direct dispatch.
    expect(dispatchMock).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({
      objectId: 42,
      actions,
    });
  });

  it("rings the top card while its chooser is open (Bolas's Citadel)", () => {
    const actions = [castAction(42), castAction(42)];
    setStore({ canPeek: true, actions });
    const { container } = render(<LibraryPile playerId={0} />);
    const ring = () => container.querySelector('[data-ability-choice-ring="true"]');
    expect(ring()).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /play sol ring from top of library/i }));
    expect(ring()).toHaveClass("shadow-[0_0_0_2px_#67e8f9,0_0_14px_4px_rgba(103,232,249,0.55)]");

    act(() => useUiStore.getState().setPendingAbilityChoice(null));
    expect(ring()).toBeNull();
  });

  it("shows an opponent library top when Rust projects it as visible", () => {
    setOpponentLibraryTop("Lightning Bolt", { displayVisible: true });
    render(<LibraryPile playerId={1} />);
    const button = screen.getByRole("button", { name: /library \(1 card\)/i });
    expect(button).toBeInTheDocument();
    expect(button).toHaveAttribute("data-grouped-ids", "77");
    // Peeked tops use the cyan border; card-back alt text is hidden.
    expect(button.className).toContain("border-cyan-600");
    expect(screen.queryByAltText("Card back")).not.toBeInTheDocument();
  });

  it("shows and casts an opponent's projected top card when the engine offers the action", () => {
    const action = castAction(77);
    setOpponentLibraryTop("Lightning Bolt", { displayVisible: true, actions: [action] });
    render(<LibraryPile playerId={1} />);

    const button = screen.getByRole("button", { name: /play lightning bolt from top of library/i });
    expect(button).toHaveAttribute("data-library-top-cast", "true");
    expect(screen.getByRole("img", { name: "Lightning Bolt" })).toBeInTheDocument();
    fireEvent.click(button);
    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith(action);
  });

  it("keeps an opponent library top hidden when nothing reveals it (no leak)", () => {
    // Regression guard (#2631): single-player renders the raw, unredacted state,
    // so the opponent's top carries a real name even when the projection hides it.
    setOpponentLibraryTop("Lightning Bolt");
    render(<LibraryPile playerId={1} />);
    const button = screen.getByRole("button", { name: /library \(1 card\)/i });
    expect(button.className).toContain("border-gray-600");
    expect(button).not.toHaveAttribute("data-grouped-ids");
    expect(button).toHaveAttribute("data-library-top-cast", "false");
    expect(button).toBeDisabled();
    expect(screen.getByAltText("Card back")).toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Lightning Bolt" })).not.toBeInTheDocument();
    fireEvent.click(button);
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("uses reveal state only for the public-reveal treatment, not visibility", () => {
    setOpponentLibraryTop("Lightning Bolt", { revealedCards: [77], displayVisible: true });
    render(<LibraryPile playerId={1} />);
    const button = screen.getByRole("button", { name: /library \(1 card\)/i });
    expect(button.className).toContain("border-amber-500");
    expect(screen.queryByAltText("Card back")).not.toBeInTheDocument();
  });

  it("keeps a masked opponent library top hidden", () => {
    setOpponentLibraryTop(HIDDEN_CARD_NAME);
    render(<LibraryPile playerId={1} />);
    const button = screen.getByRole("button", { name: /library \(1 card\)/i });
    expect(button.className).toContain("border-gray-600");
    expect(screen.getByAltText("Card back")).toBeInTheDocument();
  });

  it("does not dispatch when there is no play action", () => {
    setStore({ canPeek: true, actions: [] });
    render(<LibraryPile playerId={0} />);
    const button = screen.getByRole("button", { name: /library \(1 card\)/i });
    expect(button).not.toBeDisabled();
    fireEvent.click(button);
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("pluralizes the hidden-library aria label", () => {
    setStore({ canPeek: false, actions: [] });
    render(<LibraryPile playerId={0} />);
    expect(screen.getByRole("button", { name: /library \(1 card\)/i })).toBeInTheDocument();

    cleanup();

    setStore({ topCardId: 43, canPeek: false, actions: [] });
    useGameStore.setState((state) => ({
      gameState: state.gameState
        ? {
            ...state.gameState,
            objects: {
              ...state.gameState.objects,
              44: makeObject(44, "Mox Pearl"),
            },
            players: state.gameState.players.map((player, index) =>
              index === 0 ? { ...player, library: [43, 44] } : player,
            ),
          }
        : state.gameState,
    }));
    render(<LibraryPile playerId={0} />);
    expect(screen.getByRole("button", { name: /library \(2 cards\)/i })).toBeInTheDocument();
  });

  it("long-press previews the visible top card without dispatching", () => {
    vi.useFakeTimers();
    setStore({ canPeek: true, actions: [] });
    render(<LibraryPile playerId={0} />);
    const button = screen.getByRole("button", { name: /library \(1 card\)/i });

    fireEvent.pointerDown(button, {
      button: 0,
      clientX: 10,
      clientY: 10,
      isPrimary: true,
      pointerId: 1,
      pointerType: "touch",
    });
    vi.advanceTimersByTime(500);
    fireEvent.pointerUp(button, {
      button: 0,
      clientX: 10,
      clientY: 10,
      isPrimary: true,
      pointerId: 1,
      pointerType: "touch",
    });
    fireEvent.click(button);

    expect(dispatchMock).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
    expect(useUiStore.getState().previewSticky).toBe(true);
  });

  it("opens the library viewer instead of casting when onView is wired and the top is visible", () => {
    // With a viewer available, a visible top routes the click to the modal
    // (where play-from-top lives), mirroring graveyard/exile. canView wins over
    // the direct-cast fast path.
    const onView = vi.fn();
    setStore({ canPeek: true, actions: [castAction(42)] });
    render(<LibraryPile playerId={0} onView={onView} />);
    const button = screen.getByRole("button", { name: /play sol ring from top of library/i });
    expect(button).not.toBeDisabled();
    fireEvent.click(button);
    expect(onView).toHaveBeenCalledTimes(1);
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("opens the library viewer for a revealed top with no play action", () => {
    const onView = vi.fn();
    setStore({ canPeek: true, actions: [] });
    render(<LibraryPile playerId={0} onView={onView} />);
    fireEvent.click(screen.getByRole("button", { name: /library \(1 card\)/i }));
    expect(onView).toHaveBeenCalledTimes(1);
  });

  it("does not open the viewer when the top is hidden (nothing revealed)", () => {
    // A masked top (no peek, no reveal) has nothing to show — clicking must not
    // open the modal even though onView is wired.
    const onView = vi.fn();
    setStore({ canPeek: false, actions: [] });
    render(<LibraryPile playerId={0} onView={onView} />);
    fireEvent.click(screen.getByRole("button", { name: /library \(1 card\)/i }));
    expect(onView).not.toHaveBeenCalled();
  });

  it("surfaces engine-reported play action even without peek (engine is authoritative)", () => {
    setStore({ canPeek: false, actions: [castAction(42)] });
    render(<LibraryPile playerId={0} />);
    // Without peek the top name is hidden, so aria-label falls back to the
    // generic "from top of library" phrasing.
    const button = screen.getByRole("button", { name: /play top of library from top of library/i });
    expect(button).not.toBeDisabled();
  });
});

describe("LibraryPile flight veil", () => {
  beforeEach(() => {
    useAnimationStore.getState().clearQueue();
  });

  afterEach(() => {
    cleanup();
    useAnimationStore.getState().clearQueue();
  });

  it("shows a back in place of a visible top card that is in flight, keeping the count", () => {
    setStore({ canPeek: true, actions: [] });
    useAnimationStore.getState().veilFlight(42);

    render(<LibraryPile playerId={0} />);

    expect(screen.queryByRole("img", { name: "Sol Ring" })).toBeNull();
    expect(screen.getByAltText("Card back")).toBeInTheDocument();
    expect(screen.getByText("1")).toBeInTheDocument();
  });

  it("ignores a veil that belongs to another zone's surface", () => {
    setStore({ canPeek: true, actions: [] });
    useAnimationStore.getState().veilFlight(42, "Hand");

    render(<LibraryPile playerId={0} />);

    expect(screen.getByRole("img", { name: "Sol Ring" })).toBeInTheDocument();
  });

  it("shows the visible top card again once the flight releases it", () => {
    setStore({ canPeek: true, actions: [] });
    useAnimationStore.getState().veilFlight(42);
    render(<LibraryPile playerId={0} />);

    act(() => useAnimationStore.getState().unveilFlight(42));

    expect(screen.getByRole("img", { name: "Sol Ring" })).toBeInTheDocument();
  });

  it("keeps a hidden top card anonymous while it is in flight", () => {
    setStore({ canPeek: false, actions: [] });
    useAnimationStore.getState().veilFlight(42);

    render(<LibraryPile playerId={0} />);

    expect(screen.getByAltText("Card back")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /library \(1 card\)/i })).not.toHaveAttribute(
      "data-grouped-ids",
    );
  });

  it("ignores a flight veil on a card below the top", () => {
    setStore({ canPeek: true, actions: [] });
    useGameStore.setState((state) => ({
      gameState: state.gameState
        ? {
            ...state.gameState,
            objects: { ...state.gameState.objects, 43: makeObject(43, "Mox Pearl") },
            players: state.gameState.players.map((player, index) =>
              index === 0 ? { ...player, library: [42, 43] } : player,
            ),
          }
        : state.gameState,
    }));
    useAnimationStore.getState().veilFlight(43);

    render(<LibraryPile playerId={0} />);

    expect(screen.getByText("2")).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Sol Ring" })).toBeInTheDocument();
  });
});

it("clears the foil on the revealed top when the projection conceals it", () => {
  const name = "Eternal Witness";
  const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const src = `https://cards.scryfall.io/normal/front/3/9/${printingId}.jpg?1783915632`;
  const printing = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } } as const;
  const printed_ref = { oracle_id: oracleId, face_name: name };
  const image = { src, isLoading: false, isRotated: false, isFlip: false };
  const ownerFace = { printing, oracleId, printingId, faceIndex: 0, generation: printingId, source: { kind: "remote", src } } as const;

  setStore({ canPeek: true, actions: [], topCardName: name });
  const state = useGameStore.getState().gameState!;
  state.objects[42] = { ...state.objects[42], printed_ref, printing };
  const mock = vi.mocked(useCardImage);
  const previous = mock.getMockImplementation()!;
  mock.mockImplementation((cardName, options) => options?.ownerPrinting ? { ...image, ownerFace } : previous(cardName, options));
  try {
    const { container } = render(<LibraryPile playerId={0} />);
    const node = screen.getByAltText(name);

    expect(node).toHaveAttribute("src", src);
    expect(node.nextElementSibling?.hasAttribute("data-card-foil") ?? false).toBe(false);
    Object.defineProperties(node, {
      decode: { value: undefined }, currentSrc: { value: src, configurable: true },
      complete: { value: true, configurable: true },
      naturalWidth: { value: 488, configurable: true }, naturalHeight: { value: 680, configurable: true },
    });
    fireEvent.load(node);
    expect(node.nextElementSibling).toHaveAttribute("data-card-foil", "standard");

    act(() => setStore({ canPeek: false, actions: [] }));
    expect(screen.getByAltText("Card back")).toBeInTheDocument();
    expect(container.querySelector("[data-card-foil]")).toBeNull();
  } finally {
    mock.mockImplementation(previous);
  }
});

describe("LibraryPile playable-top ring", () => {
  const classes = (value: string) => value.split(" ");
  const top = (container: HTMLElement) => container.querySelector<HTMLElement>("[data-library-top-cast]")!;

  afterEach(() => {
    cleanup();
    dispatchMock.mockClear();
  });

  // Future Sight: "Play with the top card of your library revealed. You may play lands and cast
  // spells from the top of your library." Grizzly Bears ({1}{G}) on top, two untapped Forests.
  // The reveal is public: everyone sees the card, and no private look is granted.
  function setFutureSight() {
    const BEARS = 42;
    const bears = buildGameObjectWithCoreTypes(["Creature"], {
      id: BEARS, card_id: BEARS, zone: "Library", name: "Grizzly Bears", owner: 0, controller: 0,
      mana_cost: { type: "Cost", shards: ["Green"], generic: 1 },
      power: 2, toughness: 2, base_power: 2, base_toughness: 2, timestamp: 1, entered_battlefield_turn: null,
      display_visible_to_viewer: true,
    });
    const onBattlefield = (id: number, name: string, core: string[], supertypes: string[] = []) => buildGameObjectWithCoreTypes(core, {
      id, card_id: id, zone: "Battlefield", name, owner: 0, controller: 0, tapped: false, entered_battlefield_turn: 1,
      card_types: { supertypes, core_types: core, subtypes: name === "Forest" ? ["Forest"] : [] },
    });
    const gameState = buildGameState({
      active_player: 0,
      objects: buildObjectMap(bears, onBattlefield(60, "Future Sight", ["Enchantment"]),
        onBattlefield(61, "Forest", ["Land"], ["Basic"]), onBattlefield(62, "Forest", ["Land"], ["Basic"])),
      players: buildPlayers([{ id: 0, library: [BEARS], can_look_at_top_of_library: false }, { id: 1, can_look_at_top_of_library: false }]),
      battlefield: [60, 61, 62],
      exile: [],
      stack: [],
      revealed_cards: [BEARS],
      waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    });
    const cast = [castAction(BEARS)];
    useGameStore.setState({
      gameState, waitingFor: gameState.waiting_for, legalActions: cast, legalActionsByObject: { [String(BEARS)]: cast },
      spellCosts: {}, gameMode: "ai",
    });
    return gameState;
  }

  it("lights a revealed Future Sight top while it may be cast, and goes back to the amber revealed border once it may not", () => {
    const gameState = setFutureSight();
    const { container } = render(<LibraryPile playerId={0} />);

    expect(top(container)).toHaveAttribute("data-library-top-cast", "true");
    expect(top(container)).toHaveClass(...classes(LIBRARY_TOP_PLAYABLE), ...classes(TARGET_MARK_GLIDE));
    expect(top(container)).not.toHaveClass("border-amber-500");

    // Player 0 passes priority without casting: the opponent holds priority, the card stays
    // revealed, and the engine offers player 0 no action on it.
    const opponentsPriority = buildPriorityWaitingFor({ data: { player: 1 } });
    act(() => useGameStore.setState({
      gameState: { ...gameState, waiting_for: opponentsPriority, priority_player: 1, priority_pass_count: 1 }, waitingFor: opponentsPriority,
      legalActions: [], legalActionsByObject: {},
    }));

    expect(top(container)).toHaveAttribute("data-library-top-cast", "false");
    expect(top(container)).toHaveClass(...classes(LIBRARY_TOP_REST), ...classes(TARGET_MARK_GLIDE), "border-amber-500");
    expect(top(container)).not.toHaveClass("ring-lime-300");
    expect(top(container)).not.toHaveClass("border-lime-300");
  });

  // A private look, as with Vizier of the Menagerie: "You may look at the top card of your library any time."
  it("rests a privately seen top in the same ring made transparent, keeping the drop shadow, so lighting fades in", () => {
    setStore({ canPeek: true, actions: [] });
    const { container } = render(<LibraryPile playerId={0} />);

    expect(top(container)).toHaveAttribute("data-library-top-cast", "false");
    expect(top(container)).toHaveClass(...classes(LIBRARY_TOP_REST), ...classes(TARGET_MARK_GLIDE), "border-cyan-600");
    expect(top(container)).not.toHaveClass("ring-lime-300");
    expect(top(container)).not.toHaveClass("border-lime-300");
  });
});

