import { useCardImage } from "../../../hooks/useCardImage.ts";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { sleeveAsset } from "../../../services/sleeves";
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { anonymousDrawKey } from "../../../animation/cardDrawFlights.ts";

import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameObjectWithCoreTypes,
  buildObjectMap,
} from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import {
  OPPONENT_HAND_VERTICAL_SCALE,
  handFanGeometry,
  handFanVerticalMetrics,
} from "../handFanPresentation.ts";
import { OpponentHand } from "../OpponentHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((cardName: string) => ({
    src: cardName ? `${cardName}.png` : null,
    isLoading: false,
  })),
  useCardBackImage: () => ({
    src: "card-back.png",
    isLoading: false,
  }),
}));

function cardObject(id: number, owner: number, name: string) {
  return buildGameObjectWithCoreTypes(["Creature"], {
    id,
    card_id: id,
    owner,
    controller: owner,
    zone: "Hand",
    name,
    timestamp: id,
    entered_battlefield_turn: null,
  });
}

function createGameState() {
  const focusedCard = cardObject(11, 1, "Focused Opponent Card");
  const explicitCard = cardObject(22, 2, "Explicit Opponent Card");
  return buildGameState({
    players: buildPlayers([
      0,
      { id: 1, hand: [focusedCard.id] },
      { id: 2, hand: [explicitCard.id] },
    ]),
    objects: buildObjectMap(focusedCard, explicitCard),
    battlefield: [],
    exile: [],
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
    seat_order: [0, 1, 2],
    eliminated_players: [],
  });
}

describe("OpponentHand", () => {
  beforeEach(() => {
    useGameStore.setState({
      gameMode: "local",
      gameState: createGameState(),
    });
    useUiStore.setState({ focusedOpponent: 1 });
  });

  afterEach(() => {
    cleanup();
    Object.defineProperty(window, "innerHeight", {
      configurable: true,
      writable: true,
      value: 768,
    });
  });

  it("shows the projected back on a hidden card", () => {
    const card = cardObject(11, 1, "Grizzly Bears");
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([0, { id: 1, hand: [card.id], sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" } }]),
        objects: buildObjectMap(card),
        card_back_seats: { 11: 1 },
      }),
    });
    render(<OpponentHand playerId={1} />);
    expect(screen.getByRole("img")).toHaveAttribute("src", sleeveAsset("Slash", "#763137"));
    expect(screen.queryByAltText("Grizzly Bears")).toBeNull();
  });

  it("uses explicit playerId instead of focusedOpponent", () => {
    const state = createGameState();
    useGameStore.setState({
      gameState: {
        ...state,
        objects: {
          ...state.objects,
          11: { ...state.objects[11], display_visible_to_viewer: true },
          22: { ...state.objects[22], display_visible_to_viewer: true },
        },
      },
    });
    render(<OpponentHand playerId={2} />);

    expect(screen.getByAltText("Explicit Opponent Card")).toBeInTheDocument();
    expect(screen.queryByAltText("Focused Opponent Card")).toBeNull();
  });

  it("mirrors the shared wide, shallow hand fan geometry", () => {
    const cards = Array.from({ length: 8 }, (_, index) =>
      cardObject(100 + index, 1, `Opponent Card ${index + 1}`),
    );
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([0, { id: 1, hand: cards.map((card) => card.id) }]),
        objects: buildObjectMap(...cards),
        battlefield: [],
        exile: [],
        stack: [],
        waiting_for: buildPriorityWaitingFor(),
        seat_order: [0, 1],
        eliminated_players: [],
      }),
    });

    const { container } = render(<OpponentHand playerId={1} />);
    const renderedCards = Array.from(
      container.querySelectorAll<HTMLElement>("[data-opponent-hand-card]"),
    );
    const verticalMetrics = handFanVerticalMetrics(false, OPPONENT_HAND_VERTICAL_SCALE);
    const expectedFan = handFanGeometry(
      cards.length,
      "--opponent-hand-card-w",
      verticalMetrics.arcScale,
    );

    expect(renderedCards).toHaveLength(cards.length);
    renderedCards.forEach((card, index) => {
      expect(Number(card.dataset.handRotation)).toBeCloseTo(-expectedFan.rotation(index));
      expect(Number(card.dataset.handArc)).toBeCloseTo(expectedFan.arc(index));
    });
  });

  it("scales the mirrored fan depth on compact-height screens", () => {
    Object.defineProperty(window, "innerHeight", {
      configurable: true,
      writable: true,
      value: 440,
    });
    const cards = Array.from({ length: 8 }, (_, index) =>
      cardObject(200 + index, 1, `Compact Opponent Card ${index + 1}`),
    );
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([0, { id: 1, hand: cards.map((card) => card.id) }]),
        objects: buildObjectMap(...cards),
        battlefield: [],
        exile: [],
        stack: [],
        waiting_for: buildPriorityWaitingFor(),
        seat_order: [0, 1],
        eliminated_players: [],
      }),
    });

    const { container } = render(<OpponentHand playerId={1} />);
    const firstCard = container.querySelector<HTMLElement>("[data-opponent-hand-card]");

    expect(Number(firstCard?.dataset.handArc)).toBeCloseTo(
      16 * OPPONENT_HAND_VERTICAL_SCALE,
    );
  });

  it("shows a card when Rust projects its display visibility", () => {
    const state = createGameState();
    useGameStore.setState({
      gameState: {
        ...state,
        objects: {
          ...state.objects,
          22: { ...state.objects[22], display_visible_to_viewer: true },
        },
      },
    });

    render(<OpponentHand playerId={2} />);

    expect(screen.getByAltText("Explicit Opponent Card")).toBeInTheDocument();
  });

  it("does not reconstruct visibility from a private-look payload", () => {
    useGameStore.setState({
      gameState: { ...createGameState(), private_look_player: 1, private_look_ids: [22] },
    });

    render(<OpponentHand playerId={2} />);

    expect(screen.queryByAltText("Explicit Opponent Card")).toBeNull();
  });

  describe("flight veil", () => {
    const CARD = 11;
    const cardSelector = `[data-opponent-hand-card="${CARD}"]`;

    function cardNode(container: HTMLElement) {
      return container.querySelector<HTMLElement>(cardSelector);
    }

    beforeEach(() => {
      useAnimationStore.getState().clearQueue();
    });

    afterEach(() => {
      useAnimationStore.getState().clearQueue();
    });

    it("mounts hidden with no entrance when its object is already flight-veiled", () => {
      useAnimationStore.getState().veilFlight(CARD);

      const { container } = render(<OpponentHand playerId={1} />);

      expect(cardNode(container)!.style.visibility).toBe("hidden");
      expect(cardNode(container)!.style.opacity).toBe("1");
      // A face-down card stays face down while veiled.
      expect(screen.queryByAltText("Focused Opponent Card")).toBeNull();
    });

    it("keeps today's entrance when it mounts unveiled", () => {
      const { container } = render(<OpponentHand playerId={1} />);

      expect(cardNode(container)!.style.opacity).toBe("0");
      expect(cardNode(container)!.style.transform).toBe("translateY(-60px)");
      expect(cardNode(container)!.style.visibility).toBe("");
    });

    it("shows without replaying the entrance once the flight releases it", () => {
      useAnimationStore.getState().veilFlight(CARD);
      const { container } = render(<OpponentHand playerId={1} />);

      act(() => useAnimationStore.getState().unveilFlight(CARD));

      expect(cardNode(container)!.style.visibility).toBe("");
      expect(cardNode(container)!.style.opacity).toBe("1");
    });

    it("veils only the arriving slot in the inferred drawer's committed fan", () => {
      const { lastCommittedSeq, gameState } = useGameStore.getState();
      const seq = lastCommittedSeq + 1;
      const release = useAnimationStore.getState().holdDrawVeil(anonymousDrawKey(1, 0), seq);
      const { container } = render(<><OpponentHand playerId={1} /><OpponentHand playerId={2} layout="split" /></>);
      try {
        expect(cardNode(container)!.style.visibility).toBe("");
        const drawn = cardObject(33, 1, "Drawn Card");
        act(() => useGameStore.setState({
          lastCommittedSeq: seq,
          gameState: {
            ...gameState!,
            players: gameState!.players.map((player) => player.id === 1 ? { ...player, hand: [drawn.id] } : player),
            objects: { ...gameState!.objects, [drawn.id]: drawn },
          },
        }));
        const arriving = container.querySelector<HTMLElement>('[data-opponent-hand-card="33"]')!;
        const otherSeat = container.querySelector<HTMLElement>('[data-opponent-hand="2"] [data-draw-hand-slot="0"]')!;
        expect(cardNode(container)?.hasAttribute("data-draw-hand-slot") ?? false).toBe(false);
        expect(otherSeat.style.visibility).toBe("");
        expect(arriving.style.visibility).toBe("hidden");
        act(release);
        expect(arriving.style.visibility).toBe("");
        expect(arriving.style.opacity).toBe("1");
      } finally {
        act(() => useGameStore.setState({ lastCommittedSeq }));
        act(release);
      }
    });

    it("stays hidden through an exit that began while veiled", () => {
      useAnimationStore.getState().veilFlight(CARD);
      const { container } = render(<OpponentHand playerId={1} />);

      const state = createGameState();
      act(() => {
        useGameStore.setState({
          gameState: {
            ...state,
            players: state.players.map((player) =>
              player.id === 1 ? { ...player, hand: [] } : player,
            ),
          },
        });
      });
      act(() => useAnimationStore.getState().unveilFlight(CARD));

      // Still mounted: the exit animation is running.
      expect(cardNode(container)).not.toBeNull();
      expect(cardNode(container)!.style.visibility).toBe("hidden");
    });

    it("addresses the card by a zone-scoped anchor, not an inspection attribute", () => {
      const { container } = render(<OpponentHand playerId={1} />);

      const matches = container.querySelectorAll(cardSelector);
      expect(matches).toHaveLength(1);
      expect(matches[0]).not.toHaveAttribute("data-object-id");
    });
  });
});

it("retires the painted opponent foil when public visibility is revoked", () => {
  const name = "Eternal Witness";
  const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const src = `https://cards.scryfall.io/normal/front/3/9/${printingId}.jpg?1783915632`;
  const printing = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } } as const;
  const printed_ref = { oracle_id: oracleId, face_name: name };
  const image = { src, isLoading: false, isRotated: false, isFlip: false };
  const ownerFace = { printing, oracleId, printingId, faceIndex: 0, generation: printingId, source: { kind: "remote", src } } as const;

  const state = createGameState();
  const object = { ...state.objects[22], name, printing, printed_ref, display_visible_to_viewer: true };
  state.objects[22] = object;
  const mock = vi.mocked(useCardImage);
  const previous = mock.getMockImplementation()!;
  mock.mockImplementation((cardName, options) => options?.ownerPrinting ? { ...image, ownerFace } : previous(cardName, options));
  useGameStore.setState({ gameState: state, gameMode: "local" });
  try {
    const { container } = render(<OpponentHand playerId={2} />);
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

    act(() => useGameStore.setState({
      gameState: { ...state, objects: { ...state.objects, 22: { ...object, name: "Hidden Card", printed_ref: null, printing: null, display_visible_to_viewer: false } } },
    }));
    expect(screen.getByAltText("Card back")).toBeInTheDocument();
    expect(container.querySelector("[data-card-foil]")).toBeNull();
  } finally {
    mock.mockImplementation(previous);
    cleanup();
  }
});
