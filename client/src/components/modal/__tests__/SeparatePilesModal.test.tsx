import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

// Mirror the generated index: front and composite are aliases, and meld
// fronts/results are separate one-image entries.
const catalogFaces = vi.hoisted(() => {
  const recovery = ["recovery.png", "sanctuary.png"];
  return new Map([
    ["bala ged recovery", recovery],
    ["bala ged recovery // bala ged sanctuary", recovery],
    ["bruna, the fading light", ["bruna.png"]],
    ["brisela, voice of nightmares", ["brisela.png"]],
  ]);
});

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: (name: string, options?: { faceIndex?: number }) => ({
    src: (catalogFaces.get(name.toLowerCase())
      ?? catalogFaces.get(name.toLowerCase().split(" // ")[0]))?.[options?.faceIndex ?? 0]
      ?? (options?.faceIndex ? null : "card.png"),
    isLoading: false,
    isRotated: false,
    isFlip: false,
  }),
}));

let compactHeight = false;

afterEach(() => {
  useMultiplayerStore.setState({ playerNames: new Map() });
});

vi.mock("../../../hooks/useIsCompactHeight.ts", () => ({
  useIsCompactHeight: () => compactHeight,
}));

function makeCreature(id: number, name: string, controller: number) {
  return buildGameObject({
    id,
    card_id: id,
    owner: controller,
    controller,
    zone: "Battlefield",
    name,
    power: 1,
    toughness: 1,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    base_power: 1,
    base_toughness: 1,
    timestamp: 1,
    entered_battlefield_turn: 1,
  });
}

function baseState(waitingFor: WaitingFor) {
  return buildGameState({
    phase: "PreCombatMain",
    objects: buildObjectMap(
      makeCreature(10, "Grizzly Bears", 1),
      makeCreature(11, "Llanowar Elves", 1),
      makeCreature(12, "Birds of Paradise", 1),
    ),
    next_object_id: 100,
    battlefield: [10, 11, 12],
    waiting_for: waitingFor,
    next_timestamp: 2,
  });
}

describe("SeparatePilesPartitionModal (via CardChoiceModal)", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    compactHeight = false;
    const waitingFor: WaitingFor = {
      type: "SeparatePilesPartition",
      data: {
        player: 1,
        eligible: [10, 11, 12],
        remaining_subjects: [],
        completed: [],
        chooser: { kind: "Seat", player: 0 },
        source_id: 99,
      },
    };
    const state = baseState(waitingFor);
    useMultiplayerStore.setState({ activePlayerId: 1 });
    useGameStore.setState({
      gameMode: "online",
      gameState: state,
      waitingFor,
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("submits an empty pile A when nothing is toggled (CR 700.3d)", () => {
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SubmitPilePartition",
      data: { pile_a: [] },
    });
  });

  it.each([
    { compact: false, chooser: { kind: "Opponent" }, instruction: /An opponent will choose one/ },
    { compact: true, chooser: { kind: "Opponent" }, instruction: /An opponent chooses one/ },
    { compact: false, chooser: { kind: "Seat", player: 1 }, instruction: /Morgan will choose one/ },
    { compact: true, chooser: { kind: "Seat", player: 1 }, instruction: /Morgan chooses one/ },
  ] as const)("renders the engine chooser and faces ($compact, $chooser.kind)", ({
    compact, chooser, instruction,
  }) => {
    useMultiplayerStore.setState({ playerNames: new Map([[1, "Morgan"]]) });
    compactHeight = compact;
    const current = useGameStore.getState().waitingFor;
    if (current?.type !== "SeparatePilesPartition") throw new Error("Expected a partition prompt");
    const waitingFor = { ...current, data: { ...current.data, chooser } };
    useGameStore.setState({
      waitingFor,
      gameState: {
        ...baseState(waitingFor),
        derived: {
          private_library_pile: {
            faces: "FaceDownFirst",
            face_down_count: 0,
            face_up_names: [],
          },
        },
      },
    });
    render(<CardChoiceModal />);
    expect(screen.getByText(instruction)).toBeInTheDocument();
    fireEvent.click(screen.getByLabelText("Llanowar Elves — Face up"));
    expect(screen.getByLabelText("Llanowar Elves — Face down")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SubmitPilePartition",
      data: { pile_a: [11] },
    });
  });

  it("toggles cards into pile A in engine-provided order", () => {
    render(<CardChoiceModal />);
    // Toggle Llanowar Elves (id 11) and Birds of Paradise (id 12) into pile A;
    // Grizzly Bears (id 10) stays in pile B.
    fireEvent.click(screen.getByLabelText("Birds of Paradise — pile B"));
    fireEvent.click(screen.getByLabelText("Llanowar Elves — pile B"));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SubmitPilePartition",
      data: { pile_a: [11, 12] },
    });
  });
});

describe("SeparatePilesChoiceModal (via CardChoiceModal)", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    compactHeight = false;
    const waitingFor: WaitingFor = {
      type: "SeparatePilesChoice",
      data: {
        player: 0,
        pending: [],
        current: {
          subject: 1,
          pile_a: [10, 11],
          pile_b: [12],
        },
        source_id: 99,
      },
    };
    const state = baseState(waitingFor);
    useMultiplayerStore.setState({ activePlayerId: 0 });
    useGameStore.setState({
      gameMode: "online",
      gameState: state,
      waitingFor,
    });
  });

  afterEach(() => {
    cleanup();
    useUiStore.getState().dismissPreview();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it.each([
    { width: 1920, compact: false, pointerType: "mouse" },
    { width: 1920, compact: false, pointerType: "touch" },
    { width: 800, compact: true, pointerType: "mouse" },
    { width: 800, compact: true, pointerType: "touch" },
  ])("inspects a public card with $pointerType at width $width", ({
    width, compact, pointerType,
  }) => {
    vi.useFakeTimers();
    vi.stubGlobal("innerWidth", width);
    compactHeight = compact;
    usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
    const waitingFor = useGameStore.getState().waitingFor!;
    useGameStore.setState({
      gameState: {
        ...baseState(waitingFor),
        derived: {
          private_library_pile: {
            faces: "FaceDownFirst",
            face_down_count: 3,
            face_up_names: ["Curator of Destinies", "Birds of Paradise"],
          },
        },
      },
    });
    render(<><CardChoiceModal /><GameCardPreview /></>);
    const backs = screen.getAllByRole("img", { name: "Card back" });
    expect(backs).toHaveLength(3);
    for (const back of backs) expect(back.closest("[data-card-hover]")).toBeNull();
    expect(screen.queryByRole("img", { name: "Grizzly Bears" })).not.toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Llanowar Elves" })).not.toBeInTheDocument();

    const name = pointerType === "mouse" ? "Curator of Destinies" : "Birds of Paradise";
    const tile = screen.getByRole("group", { name });
    expect(document.querySelector("[data-card-preview]")).toBeNull();
    fireEvent.pointerEnter(tile, { pointerType });
    if (pointerType === "touch") {
      expect(document.querySelector("[data-card-preview]")).toBeNull();
      const touch = { pointerType, button: 0, isPrimary: true, pointerId: 1, clientX: 10, clientY: 10 };
      fireEvent.pointerDown(tile, touch);
      act(() => vi.advanceTimersByTime(500));
      fireEvent.pointerUp(tile, touch);
      fireEvent.click(tile);
    }

    expect(document.querySelector("[data-card-preview] img")).toHaveAttribute("alt", name);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    if (compact) {
      const overlay = document.querySelector("[data-card-preview]")!;
      if (pointerType === "mouse") {
        const querySelector = document.querySelector.bind(document);
        let pointerOnTile = true;
        // Model browser hit-testing for a stationary pointer at a
        // point shared by the tile and the preview art.
        vi.spyOn(document, "querySelector").mockImplementation((selector) => {
          if (selector === "[data-card-hover]:hover") {
            const previewIntercepts = !overlay.classList.contains("pointer-events-none")
              || overlay.querySelector(".pointer-events-auto") != null;
            return pointerOnTile && !previewIntercepts ? tile : null;
          }
          return querySelector(selector);
        });
        act(() => vi.advanceTimersByTime(1500));
        expect(useUiStore.getState().inspectedCardName).toBe(name);
        expect(overlay.querySelector("img")).toHaveAttribute("alt", name);

        // Also covers a tile moving away without a pointerleave event.
        pointerOnTile = false;
        act(() => vi.advanceTimersByTime(300));
      } else {
        act(() => vi.advanceTimersByTime(1500));
        expect(useUiStore.getState().inspectedCardName).toBe(name);
        vi.spyOn(overlay, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, width, 600));
        fireEvent.pointerDown(overlay, { pointerType, clientX: 10, clientY: 10 });
      }
      expect(useUiStore.getState().inspectedCardName).toBeNull();
    }
    expect(dispatchMock).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Choose Face Up" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChoosePile",
      data: { pile: { type: "B" } },
    });
  });

  // A wide touch device with a mouse: the finger long-presses a face-up tile
  // while a refused card is still returning, and the mouse moves on.
  const heldName = "Bala Ged Recovery // Bala Ged Sanctuary";
  function setupHeldTile() {
    vi.useFakeTimers();
    vi.stubGlobal("innerWidth", 1440);
    usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
    const waitingFor = useGameStore.getState().waitingFor!;
    useGameStore.setState({
      gameState: {
        ...baseState(waitingFor),
        derived: {
          private_library_pile: {
            faces: "FaceDownFirst",
            face_down_count: 2,
            face_up_names: [heldName, heldName],
          },
        },
      },
    });
    render(<><CardChoiceModal /><GameCardPreview /></>);
    const [tile, otherTile] = screen.getAllByRole("group", { name: heldName });
    const touch = { pointerType: "touch", button: 0, isPrimary: true, pointerId: 1, clientX: 10, clientY: 10 };
    const mouseLeave = (tile: Element) => {
      fireEvent.pointerLeave(tile, { pointerType: "mouse" });
      act(() => vi.advanceTimersByTime(50));
    };
    const { suppressCardReturnPreview, releaseCardReturnPreview } = useUiStore.getState();
    const longPressDuringRefusal = (mouse?: PointerEventInit) => {
      act(() => suppressCardReturnPreview("return"));
      if (mouse) fireEvent.pointerEnter(tile, mouse);
      fireEvent.pointerDown(tile, touch);
      act(() => vi.advanceTimersByTime(500));
      fireEvent.pointerUp(tile, touch);
      // The opening finger's lift is a touch leave: it keeps the request.
      fireEvent.pointerLeave(tile, touch);
      expect(useUiStore.getState().deliberateInspection).toMatchObject({ id: null, fallbackCardName: heldName });
    };

    return { tile, otherTile, mouseLeave, longPressDuringRefusal, releaseCardReturnPreview };
  }

  it("keeps the touch request when the revealed preview covers the tile under the mouse", () => {
    const { tile, longPressDuringRefusal, releaseCardReturnPreview } = setupHeldTile();
    const mouse = { pointerType: "mouse", pointerId: 2 };
    try {
      longPressDuringRefusal(mouse);
      expect(document.querySelector("[data-card-preview]")).toBeNull();
      act(() => releaseCardReturnPreview("return"));
      const overlay = screen.getByRole("button", { name: /Flip/ });
      expect(overlay.closest("[data-card-preview]")).toBeInTheDocument();
      fireEvent.pointerOut(tile, { ...mouse, relatedTarget: overlay });
      act(() => vi.advanceTimersByTime(300));
      expect(document.querySelector("[data-card-preview] img")).toHaveAttribute("alt", heldName);
      expect(useUiStore.getState().inspectedCardName).toBe(heldName);
      fireEvent.pointerOut(overlay, { ...mouse, relatedTarget: tile });
      // A layout shift can also send a leave and re-entry in the same frame.
      fireEvent.pointerLeave(tile, mouse);
      fireEvent.pointerEnter(tile, mouse);
      act(() => vi.advanceTimersByTime(50));
      expect(useUiStore.getState()).toMatchObject({ previewInput: "touch", previewSticky: true });
    } finally {
      act(() => releaseCardReturnPreview("return"));
    }
  });

  it("closes a face-up tile's request held by a refusal on that tile's own mouse leave, and on no other", () => {
    const { tile, otherTile, mouseLeave, longPressDuringRefusal, releaseCardReturnPreview } = setupHeldTile();
    try {
      // During the return: another tile's leave, even one of the same name, keeps the request;
      // its own tile's leave closes it, so nothing opens when the return ends.
      longPressDuringRefusal();
      mouseLeave(otherTile);
      expect(useUiStore.getState().deliberateInspection).toMatchObject({ fallbackCardName: heldName });
      mouseLeave(tile);
      expect(useUiStore.getState().deliberateInspection).toBeNull();
      act(() => releaseCardReturnPreview("return"));
      expect(useUiStore.getState().inspectedCardName).toBeNull();
      expect(document.querySelector("[data-card-preview]")).toBeNull();

      // After the return: the request it revealed outlasts another tile's leave and closes on its own.
      longPressDuringRefusal();
      act(() => releaseCardReturnPreview("return"));
      expect(document.querySelector("[data-card-preview] img")).toHaveAttribute("alt", heldName);
      mouseLeave(otherTile);
      expect(useUiStore.getState().inspectedCardName).toBe(heldName);
      mouseLeave(tile);
      expect(useUiStore.getState().inspectedCardName).toBeNull();
    } finally {
      // A failed step must not leave previews held back for the tests after it.
      act(() => releaseCardReturnPreview("return"));
    }
  });

  describe.each([
    {
      identity: "Bala Ged Recovery // Bala Ged Sanctuary",
      backLabel: "Bala Ged Sanctuary",
      frontImage: "recovery.png",
      backImage: "sanctuary.png",
      backCatalogName: undefined,
    },
    {
      identity: "Bruna, the Fading Light // Brisela, Voice of Nightmares",
      backLabel: "Brisela, Voice of Nightmares",
      frontImage: "bruna.png",
      backImage: "brisela.png",
      backCatalogName: "Brisela, Voice of Nightmares",
    },
  ])("$identity", ({ identity, backLabel, frontImage, backImage, backCatalogName }) => {
    it.each([
      { pointerType: "mouse", width: 1440 },
      { pointerType: "touch", width: 1180 },
      { pointerType: "touch", width: 800 },
    ])("lets the chooser inspect both printed faces with $pointerType at $width px", ({ pointerType, width }) => {
      vi.useFakeTimers();
      const isTouch = pointerType === "touch";
      vi.stubGlobal("innerWidth", width);
      compactHeight = width === 800;
      usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
      const waitingFor = useGameStore.getState().waitingFor!;
      useGameStore.setState({
        gameState: {
          ...baseState(waitingFor),
          derived: {
            public_pile_back_catalog_names: backCatalogName ? { [identity]: backCatalogName } : undefined,
            private_library_pile: {
              faces: "FaceDownFirst",
              face_down_count: 3,
              face_up_names: [identity],
            },
          },
        },
      });
      render(<><CardChoiceModal /><GameCardPreview /></>);
      const backs = screen.getAllByRole("img", { name: "Card back" });
      expect(backs).toHaveLength(3);
      for (const back of backs) expect(back.closest("[data-card-hover]")).toBeNull();
      const tile = screen.getByRole("group", { name: identity });
      const touch = { pointerType, button: 0, isPrimary: true, pointerId: 1, clientX: 10, clientY: 10 };
      fireEvent.pointerEnter(tile, { pointerType });
      if (isTouch) {
        fireEvent.pointerDown(tile, touch);
        act(() => vi.advanceTimersByTime(500));
        fireEvent.pointerUp(tile, touch);
        fireEvent.click(tile);
        expect(useUiStore.getState().previewSticky).toBe(true);
      }

      const overlay = document.querySelector("[data-card-preview]")!;
      expect(overlay.querySelector("img")).toHaveAttribute("alt", identity);
      expect(overlay.querySelector("img")).toHaveAttribute("src", frontImage);
      const flip = isTouch ? screen.getByRole("button", { name: /Flip/ }) : null;
      if (flip) {
        vi.spyOn(overlay, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, width, 600));
        act(() => vi.advanceTimersByTime(1));
        fireEvent.pointerDown(flip, touch);
        fireEvent.pointerUp(flip, touch);
        fireEvent.click(flip);
      } else {
        fireEvent.keyDown(window, { key: "Control" });
      }
      expect(overlay.querySelector("img")).toHaveAttribute("alt", backLabel);
      expect(overlay.querySelector("img")).toHaveAttribute("src", backImage);
      if (flip) fireEvent.click(flip);
      else fireEvent.keyUp(window, { key: "Control" });
      expect(overlay.querySelector("img")).toHaveAttribute("alt", identity);
      expect(dispatchMock).not.toHaveBeenCalled();
    });
  });

  it.each(["Morgan", undefined])("identifies the pile subject with name %s", (name) => {
    useMultiplayerStore.setState({ playerNames: new Map(name ? [[1, name]] : []) });
    render(<CardChoiceModal />);
    expect(screen.getByText(`Choose one of ${name ?? "Seat 2"}'s piles.`)).toBeInTheDocument();
  });

  it("dispatches ChoosePile A", () => {
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Choose Pile A" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChoosePile",
      data: { pile: { type: "A" } },
    });
  });

  it("dispatches ChoosePile B", () => {
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Choose Pile B" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChoosePile",
      data: { pile: { type: "B" } },
    });
  });
});
