import { useCardImage } from "../../../hooks/useCardImage.ts";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, WaitingFor } from "../../../adapter/types.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildPriorityWaitingFor,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { TARGET_MARK, TARGET_MARK_GLIDE, TARGET_MARK_REST } from "../../../viewmodel/boardAffordance.ts";
import { GraveyardPile } from "../GraveyardPile.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn(() => ({ src: "card.png", isLoading: false })),
}));

const FIRST = 101;
const TOP = 102;

function setGraveyard(graveyard: number[]) {
  const first = buildGameObject({ id: FIRST, name: "First Card", zone: "Graveyard", entered_battlefield_turn: null });
  const top = buildGameObject({ id: TOP, name: "Top Card", zone: "Graveyard", entered_battlefield_turn: null });
  const gameState = buildGameState({
    players: buildPlayers([{ id: 0, graveyard }, 1]),
    objects: buildObjectMap(first, top),
    battlefield: [],
    exile: [],
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
  });
  useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, legalActionsByObject: {} });
}

function renderPile() {
  const { container } = render(<GraveyardPile playerId={0} onClick={vi.fn()} />);
  return container.querySelector<HTMLElement>('[data-graveyard-pile="0"]');
}

beforeEach(() => {
  useAnimationStore.getState().clearQueue();
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useGameStore.setState({ gameState: null, waitingFor: null, legalActionsByObject: {} });
});

// Your graveyard holds two creature cards and an instant; Grizzly Bears is on the opponent's battlefield.
const RUNECLAW = 200;
const BOLT = 201;
const GRAVEDIGGER = 204;
const BEARS = 300;
// The spells being cast from the hand, where each stays until its cast is finished.
const RAISE_DEAD = 150;
const BOLT_CAST = 151;
// Treasure Cruise, being paid for with Delve.
const TREASURE_CRUISE = 152;

function setRaiseDeadBoard() {
  const card = (id: number, name: string, core: string, subtypes: string[], zone: "Graveyard" | "Battlefield" | "Hand", owner = 0) =>
    buildGameObject({ id, name, zone, owner, controller: owner, entered_battlefield_turn: zone === "Battlefield" ? 1 : null,
      card_types: { supertypes: [], core_types: [core], subtypes },
      ...(core === "Creature" ? { power: 2, toughness: 2, base_power: 2, base_toughness: 2 } : {}) });
  const gameState = buildGameState({
    players: buildPlayers([{ id: 0, graveyard: [RUNECLAW, BOLT, GRAVEDIGGER] }, 1]),
    objects: buildObjectMap(
      card(RUNECLAW, "Runeclaw Bear", "Creature", ["Bear"], "Graveyard"),
      card(BOLT, "Lightning Bolt", "Instant", [], "Graveyard"),
      card(GRAVEDIGGER, "Gravedigger", "Creature", ["Zombie"], "Graveyard"),
      card(BEARS, "Grizzly Bears", "Creature", ["Bear"], "Battlefield", 1),
      card(RAISE_DEAD, "Raise Dead", "Sorcery", [], "Hand"),
      card(BOLT_CAST, "Lightning Bolt", "Instant", [], "Hand"),
      card(TREASURE_CRUISE, "Treasure Cruise", "Sorcery", [], "Hand"),
    ),
    battlefield: [BEARS],
    exile: [],
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
  });
  useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, legalActionsByObject: {} });
}

/** Puts this prompt in both copies, the game state's and the store's, as the engine publishes it. */
function prompt(waitingFor: WaitingFor, legalActionsByObject: Record<string, GameAction[]> = {}) {
  const { gameState } = useGameStore.getState();
  useGameStore.setState({ gameState: { ...gameState!, waiting_for: waitingFor }, waitingFor, legalActionsByObject });
}

/** The target prompt for this spell, offering exactly these targets. */
function targetPrompt(spell: number, ...legal: ({ Object: number } | { Player: number })[]) {
  return buildTargetSelectionWaitingFor({
    data: {
      player: 0,
      pending_cast: buildPendingCast({ object_id: spell, card_id: spell }),
      target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
      selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
    },
  });
}

const classes = (value: string) => value.split(" ");
const AMBER_DELVE = ["ring-2", "ring-amber-400/60", "shadow-[0_0_12px_3px_rgba(201,176,55,0.8)]"];

/** Raise Dead: "Return target creature card from your graveyard to your hand." Both creature cards are legal. */
const raiseDead = () => targetPrompt(RAISE_DEAD, { Object: RUNECLAW }, { Object: GRAVEDIGGER });

describe("GraveyardPile target mark", () => {
  it("rings the pile in the battlefield's lime while it holds a legal target, and glides (Raise Dead)", () => {
    setRaiseDeadBoard();
    act(() => prompt(raiseDead()));

    const pile = renderPile()!;

    expect(pile).toHaveClass(...classes(TARGET_MARK), ...classes(TARGET_MARK_GLIDE));
    expect(pile).not.toHaveClass("ring-amber-400/60");
  });

  it("rests in the same ring made transparent, so lighting fades in rather than snapping", () => {
    setRaiseDeadBoard();

    const pile = renderPile()!;

    expect(pile).toHaveClass(...classes(TARGET_MARK_REST), ...classes(TARGET_MARK_GLIDE));
    expect(pile).not.toHaveClass("ring-lime-300");
    expect(pile).not.toHaveClass("outline-black/80");
    // No outline at rest: a focused pile keeps the browser's focus ring.
    expect(pile).not.toHaveClass("outline");
  });

  it("stays at rest when the prompt's legal targets are elsewhere (Lightning Bolt: any target)", () => {
    setRaiseDeadBoard();
    act(() => prompt(targetPrompt(BOLT_CAST, { Object: BEARS }, { Player: 0 }, { Player: 1 })));

    const pile = renderPile()!;

    expect(pile).toHaveClass(...classes(TARGET_MARK_REST));
    expect(pile).not.toHaveClass("ring-lime-300");
  });

  it("keeps main's amber glow for a Delve payment (CR 702.66), not the target ring (Treasure Cruise)", () => {
    setRaiseDeadBoard();
    // Delve may exile any card from your graveyard.
    const delve = (id: number): GameAction => ({ type: "TapForConvoke", data: { object_id: id, mana_type: "Colorless" } });
    act(() => prompt(
      buildManaPaymentWaitingFor({ data: { player: 0, convoke_mode: "Delve" } }),
      Object.fromEntries([RUNECLAW, BOLT, GRAVEDIGGER].map((id) => [String(id), [delve(id)]])),
    ));

    const pile = renderPile()!;

    expect(pile).toHaveClass(...AMBER_DELVE);
    expect(pile).not.toHaveClass("ring-lime-300");
  });
});

describe("GraveyardPile flight veil", () => {
  it("shows the card beneath a top card that is still in flight, keeping the count and anchor", () => {
    setGraveyard([FIRST, TOP]);
    useAnimationStore.getState().veilFlight(TOP);

    const pile = renderPile();

    expect(screen.getByAltText("First Card")).toBeInTheDocument();
    expect(screen.queryByAltText("Top Card")).toBeNull();
    expect(pile).toHaveTextContent("2");
    expect(pile).toHaveAttribute("data-grouped-ids", `${FIRST} ${TOP}`);
  });

  it("shows a card arriving from the battlefield while the Battlefield departure is veiled", () => {
    setGraveyard([FIRST, TOP]);
    useAnimationStore.getState().veilFlight(TOP, "Battlefield");

    renderPile();

    expect(screen.getByAltText("Top Card")).toBeInTheDocument();
  });

  it("shows an empty frame when every card is in flight, keeping the pile and count", () => {
    setGraveyard([FIRST, TOP]);
    useAnimationStore.getState().veilFlight(FIRST);
    useAnimationStore.getState().veilFlight(TOP);

    const pile = renderPile();

    expect(pile).not.toBeNull();
    expect(screen.queryByRole("img")).toBeNull();
    expect(pile).toHaveTextContent("2");
  });

  it("keeps a one-card pile rendered while its only card is in flight", () => {
    setGraveyard([TOP]);
    useAnimationStore.getState().veilFlight(TOP);

    const pile = renderPile();

    expect(pile).not.toBeNull();
    expect(screen.queryByRole("img")).toBeNull();
    expect(pile).toHaveTextContent("1");
  });

  it("ignores a flight veil on a card below the top", () => {
    setGraveyard([FIRST, TOP]);
    useAnimationStore.getState().veilFlight(FIRST);

    renderPile();

    expect(screen.getByAltText("Top Card")).toBeInTheDocument();
  });

  it("shows the top card once its flight releases it", () => {
    setGraveyard([FIRST, TOP]);
    useAnimationStore.getState().veilFlight(TOP);
    renderPile();

    act(() => useAnimationStore.getState().unveilFlight(TOP));

    expect(screen.getByAltText("Top Card")).toBeInTheDocument();
  });
});

it("keeps the same top-card image mounted during a pending refresh", () => {
  setGraveyard([TOP]);
  const mock = vi.mocked(useCardImage);
  const previous = mock.getMockImplementation()!;
  const onClick = vi.fn();
  let isLoading = false;
  mock.mockImplementation(() => ({ src: "card.png", isLoading, isRotated: false, isFlip: false }));
  try {
    const { rerender } = render(<GraveyardPile playerId={0} onClick={onClick} />);
    const image = screen.getByRole("img", { name: "Top Card" });

    isLoading = true;
    rerender(<GraveyardPile playerId={0} onClick={onClick} />);

    expect(screen.queryByRole("img", { name: "Top Card" })).toBe(image);
    expect(image).toHaveAttribute("src", "card.png");
  } finally {
    mock.mockImplementation(previous);
  }
});

it("foils the loaded graveyard top until a different card takes its place", () => {
  const name = "Eternal Witness";
  const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const src = `https://cards.scryfall.io/normal/front/3/9/${printingId}.jpg?1783915632`;
  const printing = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } } as const;
  const printed_ref = { oracle_id: oracleId, face_name: name };
  const image = { src, isLoading: false, isRotated: false, isFlip: false };
  const ownerFace = { printing, oracleId, printingId, faceIndex: 0, generation: printingId, source: { kind: "remote", src } } as const;

  setGraveyard([FIRST, TOP]);
  const state = useGameStore.getState().gameState!;
  state.objects[TOP] = { ...state.objects[TOP], name, printed_ref, printing };
  const mock = vi.mocked(useCardImage);
  const previous = mock.getMockImplementation()!;
  mock.mockImplementation((cardName, options) => options?.ownerPrinting ? { ...image, ownerFace } : previous(cardName, options));
  try {
    const pile = renderPile()!;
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

    act(() => setGraveyard([FIRST]));
    expect(screen.getByAltText("First Card")).toBeInTheDocument();
    expect(pile.querySelector("[data-card-foil]")).toBeNull();
  } finally {
    mock.mockImplementation(previous);
  }
});
