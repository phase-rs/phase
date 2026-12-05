import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameObject } from "../../../adapter/types.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useCardBackImage, useCardImage } from "../../../hooks/useCardImage.ts";
import { useCardHover } from "../../../hooks/useCardHover.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers } from "../../../test/factories/gameStateFactory.ts";
import { ZONE_THEME } from "../../../viewmodel/zoneAffordance.ts";
import { CompanionFanCard } from "../CompanionFanCard.tsx";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";
import { OpponentHand } from "../OpponentHand.tsx";

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchInteraction: vi.fn(),
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: vi.fn(() => ({ src: "installed-back.png", isLoading: false })),
  useCardImage: vi.fn(),
}));
vi.mock("../../../hooks/useCardHover.ts", () => ({
  useCardHover: vi.fn(() => ({ handlers: {}, firedRef: { current: false } })),
}));

const mockUseCardImage = vi.mocked(useCardImage);
const mockUseCardBackImage = vi.mocked(useCardBackImage);
const mockUseCardHover = vi.mocked(useCardHover);

function secretOpponent(): GameObject {
  return buildGameObject({
    id: 22,
    card_id: 22,
    owner: 1,
    controller: 1,
    zone: "Hand",
    name: "SECRET FACE",
    printed_ref: { oracle_id: "secret-oracle", face_name: "SECRET FACE" },
    token_image_ref: {
      scryfall_id: "secret-printing",
      scryfall_oracle_id: "secret-token-oracle",
      face_name: "SECRET TOKEN",
      preset_id: "secret-preset",
    },
  });
}

function seed(object: GameObject): void {
  useGameStore.setState({
    gameMode: "local",
    gameState: buildGameState({
      players: buildPlayers([0, { id: 1, hand: [object.id] }]),
      objects: buildObjectMap(object),
      seat_order: [0, 1],
    }),
  });
  useUiStore.setState({ focusedOpponent: 1 });
}

beforeEach(() => seed(secretOpponent()));

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
  useUiStore.setState({ mobileHandOpen: false, focusedOpponent: null, previewSource: null });
});

describe("visual-pack opponent hand boundary", () => {
  it("renders a fixed back without mounting face or hover authority", () => {
    const { container } = render(<OpponentHand playerId={1} />);

    expect(mockUseCardImage).not.toHaveBeenCalled();
    expect(mockUseCardHover).not.toHaveBeenCalled();
    expect(mockUseCardBackImage).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("img", { name: "Card back" })).toHaveAttribute(
      "src",
      "installed-back.png",
    );
    expect(container.innerHTML).not.toContain("SECRET");
    expect(container.innerHTML).not.toContain("secret-oracle");
  });

  it("uses projected visible identity and never degrades a failed face into a back", () => {
    seed({ ...secretOpponent(), display_visible_to_viewer: true });
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "installed-face.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      rungs: { small: "installed-small.png", normal: "installed-normal.png" },
      advanceFailedSource,
    });

    const { rerender } = render(<OpponentHand playerId={1} />);
    expect(mockUseCardImage).toHaveBeenCalledWith("SECRET FACE", expect.objectContaining({
      size: "small",
      oracleId: "secret-oracle",
      faceName: "SECRET FACE",
    }));
    expect(mockUseCardHover).toHaveBeenCalledWith(22);
    expect(mockUseCardBackImage).not.toHaveBeenCalled();
    const image = screen.getByRole("img", { name: "SECRET FACE" });
    fireEvent.error(image);
    expect(advanceFailedSource).toHaveBeenCalledWith("installed-face.png");

    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    rerender(<OpponentHand playerId={1} />);
    expect(screen.getByRole("img", { name: "SECRET FACE" })).toHaveTextContent("SECRET FACE");
    expect(mockUseCardBackImage).not.toHaveBeenCalled();
  });

  it("renders a back for an engine-redacted card instead of its placeholder name", () => {
    seed({ ...secretOpponent(), name: "Hidden Card", printed_ref: null, display_visible_to_viewer: false });

    render(<OpponentHand playerId={1} />);

    expect(mockUseCardImage).not.toHaveBeenCalled();
    expect(screen.getByRole("img", { name: "Card back" })).toBeInTheDocument();
    expect(screen.queryByText("Hidden Card")).toBeNull();
  });

  it("honors engine-projected visibility", () => {
    const projected = { ...secretOpponent(), display_visible_to_viewer: true };
    seed(projected);
    mockUseCardImage.mockReturnValue({
      src: "projected-face.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<OpponentHand playerId={1} />);

    expect(mockUseCardImage).toHaveBeenCalledWith(
      "SECRET FACE",
      expect.objectContaining({ oracleId: "secret-oracle", faceName: "SECRET FACE" }),
    );
    expect(mockUseCardBackImage).not.toHaveBeenCalled();
  });
});

describe("visual-pack owned hand surfaces", () => {
  it("keeps companion normal rungs coupled and advances the exact source", () => {
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "installed-companion-normal.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      rungs: {
        small: "installed-companion-small.png",
        normal: "installed-companion-normal.png",
      },
      advanceFailedSource,
    });

    render(
      <CompanionFanCard
        companion={{ card: { card: { name: "Lurrus" }, count: 1 }, used: false }}
        canActivate={false}
        theme={ZONE_THEME.companion}
        rotation={0}
        arcOffset={0}
        restingY={0}
        hoverY={0}
        marginLeft={0}
        zIndex={1}
      />,
    );

    expect(mockUseCardImage).toHaveBeenCalledWith("Lurrus", { size: "normal" });
    const image = screen.getByRole("img", { name: "Lurrus" });
    expect(image).toHaveAttribute(
      "srcset",
      "installed-companion-small.png 146w, installed-companion-normal.png 488w",
    );
    fireEvent.error(image);
    expect(advanceFailedSource).toHaveBeenCalledWith("installed-companion-normal.png");
  });

  it("forwards the mobile hand object's current face and token provenance", () => {
    const token = buildGameObject({
      id: 31,
      owner: 0,
      controller: 0,
      zone: "Hand",
      name: "Localized Spirit",
      display_source: "Token",
      printed_ref: {
        oracle_id: "current-oracle",
        face_name: "Localized Spirit",
      },
      token_image_ref: {
        scryfall_id: "token-printing",
        scryfall_oracle_id: "token-oracle",
        face_name: "Spirit",
        preset_id: "token-preset",
      },
    });
    useGameStore.setState({
      gameMode: "local",
      gameState: buildGameState({
        players: buildPlayers([{ id: 0, hand: [token.id] }, 1]),
        objects: buildObjectMap(token),
        seat_order: [0, 1],
      }),
      legalActionsByObject: {},
      spellCosts: {},
    });
    useUiStore.setState({ mobileHandOpen: true });
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "installed-token-normal.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      rungs: { small: "installed-token-small.png", normal: "installed-token-normal.png" },
      advanceFailedSource,
    });

    render(<MobileHandDrawer />);

    expect(mockUseCardImage).toHaveBeenCalledWith(
      "Localized Spirit",
      expect.objectContaining({
        size: "normal",
        oracleId: "current-oracle",
        faceName: "Localized Spirit",
        isToken: true,
        tokenImageRef: expect.objectContaining({ scryfall_id: "token-printing" }),
      }),
    );
    const image = screen.getByRole("img", { name: "Localized Spirit" });
    expect(image).toHaveAttribute(
      "srcset",
      "installed-token-small.png 146w, installed-token-normal.png 488w",
    );
    fireEvent.error(image);
    expect(advanceFailedSource).toHaveBeenCalledWith("installed-token-normal.png");
  });

  it("closes and disables the mobile hand drawer when a local board choice begins", () => {
    const card = buildGameObject({
      id: 32,
      owner: 0,
      controller: 0,
      zone: "Hand",
      name: "Mobile Hand Card",
    });
    useGameStore.setState({
      gameMode: "local",
      gameState: buildGameState({
        players: buildPlayers([{ id: 0, hand: [card.id] }, 1]),
        objects: buildObjectMap(card),
        seat_order: [0, 1],
      }),
      legalActionsByObject: {},
      spellCosts: {},
    });
    useUiStore.setState({ mobileHandOpen: true });
    mockUseCardImage.mockReturnValue({
      src: "installed-hand-card.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    const { rerender } = render(<MobileHandDrawer />);
    expect(screen.getByRole("img", { name: "Mobile Hand Card" })).toBeInTheDocument();
    expect(mockUseCardHover).toHaveBeenCalledWith(card.id, "playerHand");
    useUiStore.setState({
      inspectedObjectId: card.id,
      previewSource: "playerHand",
      previewSticky: true,
    });

    rerender(<MobileHandDrawer interactionDisabled />);

    expect(screen.queryByRole("img", { name: "Mobile Hand Card" })).not.toBeInTheDocument();
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });
});

it("gates the drawer face before pickup and the companion face while admitted", () => {
  const name = "Lurrus of the Dream-Den";
  const oracleId = "3bc757c1-3adb-4321-8832-8e1cc9e687f7";
  const printingId = "c2c9065c-54e5-473b-b2cd-f2826d92bc17";
  const src = `https://cards.scryfall.io/normal/front/c/2/${printingId}.jpg?1783916788`;
  const printing = { set_code: "mul", collector_number: "181z", resolved_finish: { foil: "standard" } } as const;
  const hand = buildGameObject({
    id: 31, owner: 0, controller: 0, zone: "Hand", name, printing,
    printed_ref: { oracle_id: oracleId, face_name: name },
  });
  useGameStore.setState({
    gameMode: "local", gameState: buildGameState({
      players: buildPlayers([{ id: 0, hand: [hand.id] }, 1]), objects: buildObjectMap(hand), seat_order: [0, 1],
    }),
    legalActionsByObject: {}, spellCosts: {},
  });
  useUiStore.setState({ mobileHandOpen: true });
  mockUseCardImage.mockImplementation((_name, options) => ({
    src, isLoading: false, isRotated: false, isFlip: false,
    ownerFace: options?.ownerPrinting ? {
      oracleId, printingId, faceIndex: 0, generation: name, printing: options.ownerPrinting, source: { kind: "remote", src },
    } : undefined,
  }));
  const complete = () => {
    const node = screen.getByRole("img", { name });
    expect(node).toHaveAttribute("src", src);
    expect(node.nextElementSibling?.hasAttribute("data-card-foil") ?? false).toBe(false);
    Object.defineProperties(node, {
      decode: { value: undefined }, currentSrc: { value: src }, complete: { value: true },
      naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
    });
    fireEvent.load(node);
    expect(node.nextElementSibling).toHaveAttribute("data-card-foil", "standard");
  };
  const drawer = render(<MobileHandDrawer />);
  complete();
  drawer.unmount();
  const companion = (projected: boolean) => (
    <CompanionFanCard
      companion={{ card: { card: { name, scryfall_oracle_id: oracleId }, count: 1 }, used: false, printing: projected ? printing : undefined }}
      canActivate={false} theme={ZONE_THEME.companion} rotation={0} arcOffset={0} restingY={0} hoverY={0} marginLeft={0} zIndex={1}
    />
  );
  const { rerender, container } = render(companion(true));
  complete();
  rerender(companion(false));
  expect(screen.getByRole("img", { name })).toHaveAttribute("src", src);
  expect(container.querySelector("[data-card-foil]")).toBeNull();
});

describe("mobile hand drawer activation confirmation", () => {
  beforeEach(() => {
    vi.mocked(dispatchAction).mockReset();
    usePreferencesStore.setState({ confirmActivations: false });
  });
  afterEach(() => {
    cleanup();
    usePreferencesStore.setState({ confirmActivations: false });
    useUiStore.setState({ mobileHandOpen: false, pendingAbilityChoice: null });
  });

  it.each([false, true])("routes Pride of the Clouds Forecast with confirmation %s", (confirmActivations) => {
    const flyingCount = {
      type: "Ref", qty: {
        type: "ObjectCount", filter: {
          type: "Typed", type_filters: ["Creature"], controller: null,
          properties: [{ type: "Another" }, { type: "WithKeyword", value: "Flying" }],
        },
      },
    };
    const card = buildGameObject({
      id: 33, owner: 0, controller: 0, zone: "Hand", name: "Pride of the Clouds",
      card_types: { core_types: ["Creature"], supertypes: [], subtypes: ["Elemental", "Cat"] },
      mana_cost: { type: "Cost", shards: ["White", "Blue"], generic: 0 },
      power: 1, toughness: 1, base_power: 1, base_toughness: 1,
      color: ["White", "Blue"], base_color: ["White", "Blue"],
      keywords: ["Flying"], base_keywords: ["Flying"],
      abilities: [{
        kind: "Activated",
        effect: {
          type: "Token", name: "Bird",
          power: { type: "Fixed", value: 1 }, toughness: { type: "Fixed", value: 1 },
          types: ["Creature", "Bird"], colors: ["White", "Blue"], keywords: ["Flying"],
          tapped: false, count: { type: "Fixed", value: 1 },
          owner: { type: "Controller" }, enters_attacking: false,
        },
        cost: { type: "Composite", costs: [
          { type: "Mana", cost: { type: "Cost", shards: ["White", "Blue"], generic: 2 } },
          { type: "Reveal", count: { type: "Fixed", value: 1 } },
        ] },
        description: "Forecast — {2}{W}{U}, Reveal Pride of the Clouds from your hand: Create a 1/1 white and blue Bird creature token with flying.",
        activation_restrictions: [{ type: "DuringYourUpkeep" }, { type: "OnlyOnceEachTurn" }],
        activation_zone: "Hand",
      }],
      static_definitions: [{
        mode: "Continuous", affected: { type: "SelfRef" },
        modifications: [
          { type: "AddDynamicPower", value: flyingCount },
          { type: "AddDynamicToughness", value: flyingCount },
        ],
        description: "Pride of the Clouds gets +1/+1 for each other creature on the battlefield with flying.",
      }],
    });
    const action: GameAction = {
      type: "ActivateAbility", data: { source_id: card.id, ability_index: 0 },
    };
    const gameState = buildGameState({
      players: buildPlayers([{
        id: 0, hand: [card.id],
        mana_pool: { mana: [
          { color: "White", source_id: 1, pip_id: 1, snow: false, restrictions: [] },
          { color: "Blue", source_id: 2, pip_id: 2, snow: false, restrictions: [] },
          { color: "Colorless", source_id: 3, pip_id: 3, snow: false, restrictions: [] },
          { color: "Colorless", source_id: 4, pip_id: 4, snow: false, restrictions: [] },
        ] },
      }, 1]),
      objects: buildObjectMap(card), seat_order: [0, 1],
      phase: "Upkeep", active_player: 0, priority_player: 0,
      waiting_for: { type: "Priority", data: { player: 0 } },
    });
    useGameStore.setState({
      gameMode: "local", gameState, waitingFor: gameState.waiting_for,
      legalActions: [action], legalActionsByObject: { [card.id]: [action] }, spellCosts: {},
    });
    useUiStore.setState({ mobileHandOpen: true, pendingAbilityChoice: null });
    usePreferencesStore.setState({ confirmActivations });
    mockUseCardImage.mockReturnValue({
      src: "drawer-card.png", isLoading: false, isRotated: false, isFlip: false,
    });

    const { container } = render(<MobileHandDrawer />);
    fireEvent.click(container.querySelector(`[data-object-id="${card.id}"]`) as HTMLElement);

    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    if (confirmActivations) {
      expect(dispatchAction).not.toHaveBeenCalled();
      expect(useUiStore.getState().pendingAbilityChoice).toEqual({ objectId: card.id, actions: [action] });
    } else {
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(action);
      expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    }
  });

  // Saw It Coming — {1}{U}{U} Instant, "Counter target spell. Foretell {1}{U}".
  function seedSawItComing(actions: GameAction[]): GameObject {
    const card = buildGameObject({
      id: 35, card_id: 35, owner: 0, controller: 0, zone: "Hand", name: "Saw It Coming",
      card_types: { core_types: ["Instant"], supertypes: [], subtypes: [] },
      mana_cost: { type: "Cost", shards: ["Blue", "Blue"], generic: 1 },
      color: ["Blue"], base_color: ["Blue"],
      keywords: [{ Foretell: { type: "Cost", shards: ["Blue"], generic: 1 } }],
      base_keywords: [{ Foretell: { type: "Cost", shards: ["Blue"], generic: 1 } }],
    });
    const gameState = buildGameState({
      players: buildPlayers([{ id: 0, hand: [card.id] }, 1]),
      objects: buildObjectMap(card), seat_order: [0, 1],
      phase: "PreCombatMain", active_player: 0, priority_player: 0,
      waiting_for: { type: "Priority", data: { player: 0 } },
    });
    useGameStore.setState({
      gameMode: "local", gameState, waitingFor: gameState.waiting_for,
      legalActions: actions, legalActionsByObject: { [card.id]: actions }, spellCosts: {},
    });
    useUiStore.setState({ mobileHandOpen: true, pendingAbilityChoice: null });
    mockUseCardImage.mockReturnValue({
      src: "drawer-card.png", isLoading: false, isRotated: false, isFlip: false,
    });
    return card;
  }

  // #11675: CR 702.143a — foretelling pays {2} and exiles the card face down,
  // so a lone Foretell must never fire on one tap, whatever the preference.
  it.each([false, true])(
    "asks before foretelling Saw It Coming when Foretell is its only action (#11675), confirmation %s",
    (confirmActivations) => {
      const foretell: GameAction = { type: "Foretell", data: { object_id: 35, card_id: 35 } };
      const card = seedSawItComing([foretell]);
      usePreferencesStore.setState({ confirmActivations });

      const { container } = render(<MobileHandDrawer />);
      fireEvent.click(container.querySelector(`[data-object-id="${card.id}"]`) as HTMLElement);

      expect(dispatchAction).not.toHaveBeenCalled();
      expect(useUiStore.getState().pendingAbilityChoice).toEqual({ objectId: card.id, actions: [foretell] });
    },
  );

  it("offers cast and foretell as a choice when both are legal", () => {
    const castSpell: GameAction = {
      type: "CastSpell", data: { object_id: 35, card_id: 35, targets: [] },
    };
    const foretell: GameAction = { type: "Foretell", data: { object_id: 35, card_id: 35 } };
    const card = seedSawItComing([castSpell, foretell]);

    const { container } = render(<MobileHandDrawer />);
    fireEvent.click(container.querySelector(`[data-object-id="${card.id}"]`) as HTMLElement);

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({
      objectId: card.id, actions: [castSpell, foretell],
    });
  });

  it("swaps the drawer card's glow for the approved ring while its chooser is open", () => {
    const card = buildGameObject({
      id: 34, owner: 0, controller: 0, zone: "Hand", name: "Lightning Bolt",
      card_types: { core_types: ["Instant"], supertypes: [], subtypes: [] },
      mana_cost: { type: "Cost", shards: ["Red"], generic: 0 },
    });
    const gameState = buildGameState({
      players: buildPlayers([{ id: 0, hand: [card.id] }, 1]),
      objects: buildObjectMap(card), seat_order: [0, 1],
      waiting_for: { type: "Priority", data: { player: 0 } },
    });
    useGameStore.setState({
      gameMode: "local", gameState, waitingFor: gameState.waiting_for,
      legalActions: [], legalActionsByObject: {}, spellCosts: {},
    });
    useUiStore.setState({ mobileHandOpen: true, pendingAbilityChoice: null });
    mockUseCardImage.mockReturnValue({
      src: "drawer-card.png", isLoading: false, isRotated: false, isFlip: false,
    });

    const { container } = render(<MobileHandDrawer />);
    const button = container.querySelector(`[data-object-id="${card.id}"]`) as HTMLElement;
    const RING = "shadow-[0_0_0_2px_#67e8f9,0_0_14px_4px_rgba(103,232,249,0.55)]";
    expect(button).not.toHaveClass(RING);

    act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: card.id, actions: [] }));
    expect(button).toHaveClass(RING);
    expect(button).not.toHaveClass("ring-1");

    act(() => useUiStore.getState().setPendingAbilityChoice(null));
    expect(button).not.toHaveClass(RING);
  });
});
