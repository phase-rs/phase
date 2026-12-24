import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameObject } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameObject,
  buildObjectMap,
  gameObjectFactory,
} from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../../hand/PlayerHand.tsx";
import { GameCardPreview } from "../GameCardPreview.tsx";

// CardPreview renders <img alt={cardName} …>; mocking the image hook lets us
// assert the forwarded name without loading Scryfall assets. Mirrors the mocks
// in CardPreview.test.tsx.
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: () => ({
    src: "card.png",
    isLoading: false,
    isRotated: false,
    isFlip: false,
  }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

function battlefieldObject(overrides: Partial<GameObject> = {}): GameObject {
  return buildGameObject({
    id: 101,
    card_id: 1,
    zone: "Battlefield",
    name: "Pithing Needle",
    mana_cost: { type: "Cost", shards: [], generic: 1 },
    ...overrides,
  });
}

function gameStateWithObject(object: GameObject) {
  return buildGameState({
    objects: buildObjectMap(object),
    next_object_id: 102,
    battlefield: [object.id],
    next_timestamp: 2,
  });
}

function inspect(object: GameObject, faceName: string | null = null): void {
  useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
  useUiStore.setState({ inspectedObjectId: object.id, inspectedFaceName: faceName });
}

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null, spellCosts: {} });
  useUiStore.setState({
    inspectedObjectId: null,
    inspectedCardName: null,
    inspectedFaceName: null,
    previewPlacement: "cursor",
    previewSource: null,
    isDragging: false,
    cardCarrySettleOwners: new Set(),
    cardReturnPreviewOwners: new Set(),
    mobileHandGesture: null,
    shiftHeld: false,
    altHeld: false,
    previewSticky: false,
  });
  // GameCardPreview adds a third store; reset it so "shift" mode doesn't leak.
  usePreferencesStore.setState({ cardPreviewMode: "follow" });
});

describe("GameCardPreview", () => {
  it("forwards the inspected object's name to the preview", () => {
    inspect(battlefieldObject());

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Pithing Needle").length).toBeGreaterThan(0);
  });

  it("previews a public historical log card after its live object is gone", () => {
    useGameStore.setState({ gameState: null, spellCosts: {} });
    useUiStore.setState({
      inspectedObjectId: 999,
      inspectedCardName: "Pithing Needle",
      previewSticky: true,
    });

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Pithing Needle").length).toBeGreaterThan(0);
  });

  // Only the board shares the screen with the docked log; a dialog covers it.
  it.each([
    { from: "a modal even when cursor-follow is preferred", placement: "side", mode: "follow", log: "0px" },
    { from: "the board in side mode", placement: "cursor", mode: "side", log: "var(--game-log-width, 0px)" },
  ] as const)("docks a preview opened from $from", async ({ placement, mode, log }) => {
    inspect(battlefieldObject());
    useUiStore.setState({ previewPlacement: placement });
    usePreferencesStore.setState({ cardPreviewMode: mode });

    const { container } = render(<GameCardPreview />);

    fireEvent.mouseMove(window, { clientX: 320, clientY: 240 });
    await act(async () => {
      await new Promise<void>((resolve) => window.requestAnimationFrame(() => resolve()));
    });

    expect(container.querySelector<HTMLElement>("[data-card-preview]")?.style.right).toBe(
      `calc(env(safe-area-inset-right) + 1rem + var(--game-right-rail-offset, 0px) + max(${log}, var(--right-drawer-width, 0px)))`,
    );
  });

  it("disables hand pointer interaction and clears a stale hand preview for a board choice", () => {
    const handCard = gameObjectFactory
      .withId(201)
      .inHand()
      .named("Hand Card")
      .build();
    const gameState = gameStateFactory
      .withPlayers({ id: 0, hand: [handCard.id] }, 1)
      .withObjects(handCard)
      .build();
    useGameStore.setState({ gameState, spellCosts: {} });
    useUiStore.setState({
      inspectedObjectId: handCard.id,
      previewSource: "playerHand",
      previewSticky: true,
    });

    const { container } = render(
      <PlayerHand interactionDisabled />,
    );

    expect(container.querySelector("[data-player-hand]")).toHaveClass("pointer-events-none");
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().previewSticky).toBe(false);
  });

  it("preserves a modal sticky preview of the same hand object when interaction becomes disabled", () => {
    const handCard = gameObjectFactory
      .withId(202)
      .inHand()
      .named("Hand Card")
      .build();
    const gameState = gameStateFactory
      .withPlayers({ id: 0, hand: [handCard.id] }, 1)
      .withObjects(handCard)
      .build();
    useGameStore.setState({ gameState, spellCosts: {} });

    const { container, rerender } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );

    act(() => {
      useUiStore.getState().inspectObjectSticky(handCard.id, undefined, "side");
    });
    rerender(
      <>
        <PlayerHand interactionDisabled />
        <GameCardPreview />
      </>,
    );

    expect(useUiStore.getState().inspectedObjectId).toBe(handCard.id);
    expect(useUiStore.getState().previewSource).toBeNull();
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(screen.getAllByAltText("Hand Card").length).toBeGreaterThan(0);
  });

  it("keeps an explicit sticky preview visible in Hold Shift mode", () => {
    inspect(battlefieldObject());
    usePreferencesStore.setState({ cardPreviewMode: "shift" });
    useUiStore.setState({ previewSticky: true });

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Pithing Needle").length).toBeGreaterThan(0);
  });

  it("anchors the preview to the hand card hovered through PlayerHand", async () => {
    const firstCard = gameObjectFactory
      .withId(201)
      .inHand()
      .named("First Card")
      .build();
    const hoveredCard = gameObjectFactory
      .withId(202)
      .inHand()
      .named("Hovered Card")
      .build();
    const gameState = gameStateFactory
      .withPlayers({ id: 0, hand: [firstCard.id, hoveredCard.id] }, 1)
      .withObjects(firstCard, hoveredCard)
      .build();
    useGameStore.setState({ gameState, spellCosts: {} });

    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    const firstSource = container.querySelector<HTMLElement>(
      `[data-hand-card][data-object-id="${firstCard.id}"]`,
    );
    const hoveredSource = container.querySelector<HTMLElement>(
      `[data-hand-card][data-object-id="${hoveredCard.id}"]`,
    );
    expect(firstSource).not.toBeNull();
    expect(hoveredSource).not.toBeNull();
    if (!firstSource || !hoveredSource) return;

    vi.spyOn(firstSource, "matches").mockReturnValue(false);
    vi.spyOn(hoveredSource, "matches").mockImplementation(
      (selector) => selector === ":hover",
    );
    vi.spyOn(hoveredSource, "getBoundingClientRect").mockReturnValue({
      bottom: 700,
      height: 140,
      left: 400,
      right: 500,
      top: 560,
      width: 100,
      x: 400,
      y: 560,
      toJSON: () => ({}),
    });
    Object.defineProperty(hoveredSource, "offsetWidth", {
      configurable: true,
      value: 100,
    });

    fireEvent.mouseEnter(hoveredSource);

    await waitFor(() => {
      const preview = container.querySelector<HTMLElement>("[data-card-preview]");
      expect(preview).not.toBeNull();
      expect(preview).toHaveStyle({ bottom: "0px" });
      expect(within(preview!).getByAltText("Hovered Card")).toBeInTheDocument();
    });
    expect(useUiStore.getState().previewSource).toBe("playerHand");
  });

  it("keeps the held card in the stable fan until direct dragging begins", () => {
    const card = gameObjectFactory
      .withId(203)
      .inHand()
      .named("Held Card")
      .build();
    const gameState = gameStateFactory
      .withPlayers({ id: 0, hand: [card.id] }, 1)
      .withObjects(card)
      .build();
    useGameStore.setState({ gameState, spellCosts: {} });

    const { container } = render(<PlayerHand />);
    const source = container.querySelector<HTMLElement>(
      `[data-hand-card][data-object-id="${card.id}"]`,
    );
    expect(source).not.toBeNull();

    const sourceOrigin = {
      bottom: 700,
      centerX: 450,
      height: 140,
      rotation: 0,
      top: 560,
      width: 100,
    };
    act(() => {
      useUiStore.getState().setMobileHandGesture({
        objectId: card.id,
        phase: "preview",
        sourceOrigin,
        offsetX: 0,
        offsetY: 0,
        playable: true,
        castReady: false,
      });
    });

    expect(source).not.toHaveAttribute("data-hand-held-source");
    expect(source).not.toHaveClass("w-0", "opacity-0");

    act(() => {
      useUiStore.getState().setMobileHandGesture({
        objectId: card.id,
        phase: "drag",
        sourceOrigin,
        offsetX: 0,
        offsetY: -24,
        playable: true,
        castReady: false,
      });
    });

    expect(source).toHaveAttribute("data-hand-held-source", "true");
    expect(source).toHaveClass("w-0", "opacity-0");
  });

  it("renders no preview while a card is being dragged", () => {
    inspect(battlefieldObject());
    useUiStore.setState({ isDragging: true });

    const { container } = render(<GameCardPreview />);

    expect(container.firstChild).toBeNull();
    expect(screen.queryByAltText("Pithing Needle")).toBeNull();
  });

  it("does not open another card's preview while a carry is still returning", () => {
    inspect(battlefieldObject({ name: "Preview Test Object" }));
    const owner = Symbol("returning card");
    useUiStore.getState().setCardCarrySettling(owner, true);
    try {
      render(<GameCardPreview />);
      expect(screen.queryByAltText("Preview Test Object")).toBeNull();
      act(() => useUiStore.getState().setCardCarrySettling(owner, false));
      expect(screen.getAllByAltText("Preview Test Object").length).toBeGreaterThan(0);
    } finally {
      useUiStore.getState().setCardCarrySettling(owner, false);
    }
  });

  it("suppresses the preview in shift mode when Shift is not held", () => {
    inspect(battlefieldObject());
    usePreferencesStore.setState({ cardPreviewMode: "shift" });
    useUiStore.setState({ shiftHeld: false });

    const { container } = render(<GameCardPreview />);

    expect(container.firstChild).toBeNull();

    // Holding Shift reveals it.
    cleanup();
    useUiStore.setState({ shiftHeld: true });
    render(<GameCardPreview />);
    expect(screen.getAllByAltText("Pithing Needle").length).toBeGreaterThan(0);
  });

  it("shows the back face when the inspection names it", () => {
    const dfc = battlefieldObject({
      name: "Delver of Secrets",
      back_face: {
        name: "Insectile Aberration",
        power: 3,
        toughness: 2,
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Insect"] },
        mana_cost: { type: "Cost", shards: [], generic: 0 },
        keywords: ["Flying"],
        abilities: [],
        color: ["Blue"],
        printed_ref: { oracle_id: "delver", face_name: "Insectile Aberration" },
        layout_kind: "Transform",
      },
    });
    inspect(dfc, "Insectile Aberration");

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Insectile Aberration").length).toBeGreaterThan(0);
  });

  it("previews a markerless face-down permanent as the generic back — identity stays hidden (#7551 review)", () => {
    // No recorded cause (older saves): there is no marker printing, but the
    // hover must still answer — with the generic card back, which reveals
    // nothing (CR 708.2a: the public face is a blank 2/2).
    inspect(battlefieldObject({ face_down: true }));

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Card back").length).toBeGreaterThan(0);
    expect(screen.queryByAltText("Pithing Needle")).toBeNull();
  });

  it("previews the Ixidron class (TurnedFaceDown) as the generic back (#7551 review)", () => {
    // `TurnedFaceDown` (an effect turned it face down, CR 708.2a) has no
    // printed marker token — same generic-back path as the unknown cause.
    inspect(
      battlefieldObject({
        face_down: true,
        face_down_cause: "TurnedFaceDown" as never,
        name: "",
      }),
    );

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Card back").length).toBeGreaterThan(0);
    expect(screen.queryByAltText("Pithing Needle")).toBeNull();
  });

  it("previews a face-down permanent when the engine projects its identity", () => {
    inspect(battlefieldObject({ face_down: true, display_visible_to_viewer: true }));

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Pithing Needle").length).toBeGreaterThan(0);
  });

  it("peeks the STORED face of the viewer's own face-down permanent (#7547)", () => {
    // The live face is blanked per CR 708.2a; the preview is the CR 708.5
    // peek, so it resolves the stored real face — on any hovered face index.
    inspect(
      battlefieldObject({
        face_down: true,
        display_visible_to_viewer: true,
        name: "",
        back_face: { name: "Hooded Hydra", layout_kind: null } as never,
      }),
    );

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Hooded Hydra").length).toBeGreaterThan(0);
  });

  it("previews an OPPONENT's face-down permanent as its cause marker (#7547)", () => {
    // The identity stays hidden; the marker carries the mechanic's reminder
    // text, which is exactly what an opponent may know.
    inspect(
      battlefieldObject({
        face_down: true,
        face_down_cause: "Morph" as never,
        name: "",
      }),
    );

    render(<GameCardPreview />);

    expect(screen.getAllByAltText("Morph").length).toBeGreaterThan(0);
    expect(screen.queryByAltText("Pithing Needle")).toBeNull();
  });
});
