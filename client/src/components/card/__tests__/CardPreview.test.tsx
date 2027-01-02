import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { cancelFrame, frame, frameData, MotionGlobalConfig, visualElementStore } from "framer-motion";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { AttackTarget, GameObject, Keyword, ObjectCounterDisplay, PlayerId } from "../../../adapter/types.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { buildKeywordViews } from "../../../test/factories/keywordViews.ts";
import { keywordMarkerOrigins, wardTwo } from "../../../test/fixtures/keywordMarkerOrigins";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { PermanentStatuses } from "../../board/PermanentStatuses.tsx";
import { CardPreview } from "../CardPreview.tsx";
import { GameCardPreview } from "../GameCardPreview.tsx";

const previewArt = vi.hoisted(() => ({ rotated: false, rotatedOracleId: null as string | null }));
const motionPreference = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof import("framer-motion")>(),
  useReducedMotion: () => motionPreference.reduced,
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((cardName: string, options?: { oracleId?: string }) => ({
    src: `${options?.oracleId ?? cardName}.png`,
    isLoading: false,
    isRotated: previewArt.rotated || (options?.oracleId != null && options.oracleId === previewArt.rotatedOracleId),
    isFlip: false,
  })),
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: (name: string | null) => (name == null ? null : []),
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

afterEach(() => {
  cleanup();
  document.querySelectorAll("[data-hand-card]").forEach((node) => node.remove());
  vi.clearAllMocks();
  previewArt.rotated = false;
  previewArt.rotatedOracleId = null;
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1280 });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 768 });
  useGameStore.setState({
    gameState: null, gameId: null, gameMode: null, spellCosts: {}, legalActionsByObject: {}, gameSessionGeneration: 0,
  });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, showCardPreviewFooter: true });
  useUiStore.getState().dismissPreview();
  motionPreference.reduced = false;
  useUiStore.setState({
    altHeld: false,
    handZoomSourceId: null,
    handZoomOwner: null,
    handZoomGeneration: null,
    cardCarrySettleOwners: new Set(),
    cardReturnPreviewOwners: new Set(),
  });
});

describe("CardPreview chosen attributes", () => {
  it("clamps an explicit preview position into the viewport", () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 768 });
    const { container } = render(<CardPreview cardName="Pithing Needle" position={{ x: 20, y: 20 }} />);

    const preview = container.querySelector<HTMLElement>("[data-card-preview]");
    expect(preview).not.toBeNull();
    expect(preview?.style.left).toBe("40px");
    expect(preview?.style.top).toBe("16px");
    expect(screen.getAllByAltText("Pithing Needle").length).toBeGreaterThan(0);
  });

  it("keeps the desktop preview mounted while its exit easing completes", async () => {
    const { container, rerender } = render(
      <CardPreview cardName="Pithing Needle" position={{ x: 20, y: 20 }} />,
    );

    rerender(<CardPreview cardName={null} position={{ x: 20, y: 20 }} />);

    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    await waitFor(() => {
      expect(container.querySelector("[data-card-preview]")).toBeNull();
    });
  });

  it.each([
    { name: "upright", width: 1280, height: 768, rotated: false, drawn: 318.1714286, left: 120.9142857 },
    { name: "upright with the old width as a floor", width: 1920, height: 520, rotated: false, drawn: 300, left: 130 },
    { name: "rotated", width: 1440, height: 900, rotated: true, drawn: 522, left: 19 },
    { name: "rotated and width-capped", width: 1024, height: 1800, rotated: true, drawn: 921.6, left: 16 },
  ])("sizes and positions a $name hand preview from its source", ({ width, height, rotated, drawn, left }) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: height });
    previewArt.rotated = rotated;
    const object = battlefieldObject({ zone: "Hand" });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.handRotation = "-4";
    source.dataset.objectId = "101";
    Object.defineProperty(source, "offsetWidth", { configurable: true, value: 120 });
    source.matches = vi.fn((selector) => selector === ":hover");
    source.getBoundingClientRect = () => ({
      bottom: 748,
      height: 168,
      left: 220,
      right: 340,
      top: 580,
      width: 120,
      x: 220,
      y: 580,
      toJSON: () => ({}),
    });
    document.body.appendChild(source);

    const { container } = render(
      <CardPreview cardName="Pithing Needle" objectId={101} handSourceObjectId={101} />,
    );

    const preview = container.querySelector<HTMLElement>("[data-card-preview]");
    expect(preview).not.toBeNull();
    expect(preview?.style.bottom).toBe("0px");
    expect(preview?.style.transformOrigin).toBe("50% 100%");
    expect(Number.parseFloat(preview!.style.left)).toBeCloseTo(left);
    const frame = screen.getByAltText("Pithing Needle").parentElement!;
    expect(frame.style.aspectRatio).toBe(rotated ? "680 / 488" : "488 / 680");
    expect(Number.parseFloat(frame.parentElement!.style.width)).toBeCloseTo(drawn);
    source.remove();
  });

  it("keeps a fitted hand preview at its share of the viewport across a resize", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1280 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 768 });
    const object = battlefieldObject({ zone: "Hand" });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.handRotation = "-4";
    source.dataset.objectId = "101";
    Object.defineProperty(source, "offsetWidth", { configurable: true, value: 120 });
    source.matches = vi.fn((selector) => selector === ":hover");
    source.getBoundingClientRect = () => ({
      bottom: 748,
      height: 168,
      left: 220,
      right: 340,
      top: 580,
      width: 120,
      x: 220,
      y: 580,
      toJSON: () => ({}),
    });
    document.body.appendChild(source);

    const { container } = render(
      <CardPreview cardName="Pithing Needle" objectId={101} handSourceObjectId={101} />,
    );

    const preview = container.querySelector<HTMLElement>("[data-card-preview]");
    expect(preview).not.toBeNull();
    expect(preview?.style.bottom).toBe("0px");
    expect(preview?.style.transformOrigin).toBe("50% 100%");
    const frame = screen.getByAltText("Pithing Needle").parentElement;
    expect(Number.parseFloat(frame?.parentElement?.style.width ?? "")).toBeCloseTo(0.58 * 768 * (5 / 7));
    expect(frame?.style.aspectRatio).toBe("488 / 680");

    act(() => {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 3840 });
      Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 2160 });
      fireEvent(window, new Event("resize"));
    });
    expect(Number.parseFloat(frame?.parentElement?.style.width ?? "")).toBeCloseTo(0.58 * 2160 * (5 / 7));
    source.remove();
  });

  describe.each([
    { name: "desktop hover", width: 1440, height: 900, touch: false },
    { name: "tablet hover", width: 1024, height: 768, touch: false },
    { name: "phone touch scrub", width: 390, height: 740, touch: true },
  ])("publishes the hand zoom source: $name", ({ width, height, touch }) => {
    function handSource() {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.handRotation = "3";
      source.dataset.objectId = "101";
      if (touch) source.dataset.handTouchActive = "true";
      Object.defineProperty(source, "offsetWidth", { configurable: true, value: 100 });
      source.matches = vi.fn((selector) => !touch && selector === ":hover");
      source.getBoundingClientRect = () => ({
        bottom: height - 10, height: 140, left: 200, right: 300, top: height - 150,
        width: 100, x: 200, y: height - 150, toJSON: () => ({}),
      });
      document.body.appendChild(source);
      return source;
    }

    it("names the source card while the zoom shows and clears it when it unmounts", () => {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
      Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: height });
      const object = battlefieldObject({ zone: "Hand" });
      useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
      const source = handSource();

      const { unmount } = render(<CardPreview cardName="Pithing Needle" objectId={101} handSourceObjectId={101} />);
      expect(useUiStore.getState().handZoomSourceId).toBe(101);

      unmount();
      expect(useUiStore.getState().handZoomSourceId).toBeNull();
      source.remove();
    });
  });

  it("does not claim a hand card when the viewport is too short to grow it, and shows the detail view instead", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1280 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 300 });
    const object = battlefieldObject({ zone: "Hand" });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = "101";
    source.matches = vi.fn((selector) => selector === ":hover");
    source.getBoundingClientRect = () => ({
      bottom: 290, height: 420, left: 200, right: 500, top: -130,
      width: 300, x: 200, y: -130, toJSON: () => ({}),
    });
    document.body.appendChild(source);

    const onDismiss = vi.fn();
    const { container } = render(
      <CardPreview cardName="Pithing Needle" objectId={101} handSourceObjectId={101} onDismiss={onDismiss} />,
    );

    const detail = container.querySelector("[data-card-preview]")!;
    expect(detail).toContainElement(screen.getByAltText("Pithing Needle"));
    // The detail is drawn separately, so the fan card must stay painted.
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    fireEvent.pointerDown(detail);
    expect(onDismiss).not.toHaveBeenCalled();
    source.remove();
  });

  it("fades in Alt's parsed abilities after opening the short-window detail in reduced motion", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1280 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 300 });
    motionPreference.reduced = true;
    const object = battlefieldObject({ zone: "Hand", name: "Walking Ballista" });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = String(object.id);
    source.matches = vi.fn((selector) => selector === ":hover");
    source.getBoundingClientRect = () => ({
      bottom: 290, height: 420, left: 200, right: 500, top: -130,
      width: 300, x: 200, y: -130, toJSON: () => ({}),
    });
    document.body.appendChild(source);

    render(<CardPreview cardName={object.name} objectId={object.id} handSourceObjectId={object.id} />);
    expect(screen.getByAltText(object.name)).toBeVisible();

    act(() => useUiStore.getState().setAltHeld(true));

    const panel = screen.getByText(/Vanilla/).closest("[data-card-preview]");
    await waitFor(() => expect(panel).toHaveStyle({ opacity: "1" }));
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
  });

  it.each([
    ["a flip card", true],
    ["a one-face card", false],
  ])("turns %s over with Ctrl in the short-window detail view only when it flips", (_kind, isFlip) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1280 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 300 });
    const name = isFlip ? "Budoka Gardener" : "Pithing Needle";
    const object = battlefieldObject({ zone: "Hand", name });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const mock = vi.mocked(useCardImage);
    const previous = mock.getMockImplementation()!;
    mock.mockImplementation((...args) => ({ ...previous(...args), isFlip }));
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = String(object.id);
    source.matches = vi.fn((selector) => selector === ":hover");
    source.getBoundingClientRect = () => ({
      bottom: 290, height: 420, left: 200, right: 500, top: -130,
      width: 300, x: 200, y: -130, toJSON: () => ({}),
    });
    document.body.appendChild(source);
    try {
      render(<CardPreview cardName={name} objectId={object.id} handSourceObjectId={object.id} />);
      const image = screen.getByAltText(name);
      expect(image).not.toHaveClass("rotate-180");

      fireEvent.keyDown(window, { key: "Control" });
      expect(image.classList.contains("rotate-180")).toBe(isFlip);
      // The detail view stays click-through: Ctrl turns it, no button does.
      expect(screen.queryByRole("button")).not.toBeInTheDocument();

      fireEvent.keyUp(window, { key: "Control" });
      expect(image).not.toHaveClass("rotate-180");
    } finally {
      mock.mockImplementation(previous);
      source.remove();
    }
  });

  it("does not claim a hand card when the preview is docked to the side", () => {
    const object = battlefieldObject({ zone: "Hand" });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = "101";
    source.matches = vi.fn((selector) => selector === ":hover");
    document.body.appendChild(source);

    render(<CardPreview cardName="Pithing Needle" objectId={101} handSourceObjectId={101} dockSide />);

    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    source.remove();
  });

  it("exits toward the hand face's new translation without a resize notification", async () => {
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = "101";
    source.matches = vi.fn((selector) => selector === ":hover");
    const face = document.createElement("div");
    face.dataset.cardCarry = "";
    const bounds = vi.spyOn(face, "getBoundingClientRect").mockReturnValue(new DOMRect(220, 580, 120, 168));
    source.append(face);
    document.body.appendChild(source);
    const { container, rerender } = render(<CardPreview cardName="Pithing Needle" handSourceObjectId={101} />);
    const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
    expect(preview).toHaveStyle({ bottom: "0px" });
    expect(bounds).toHaveBeenCalled();

    bounds.mockReturnValue(new DOMRect(340, 550, 120, 168));
    source.matches = vi.fn(() => false);
    rerender(<CardPreview cardName={null} />);

    // The old face was centered beneath the preview. Only the live destination
    // sends it rightward as it shrinks.
    await waitFor(() => expect(preview.style.transform).toMatch(/translateX\([1-9]/), { interval: 10 });
  });

  it.each([500, 1440])("keeps the compact-height hand preview sizing at %ipx", (width) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 440 });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.handTouchActive = "true";
    source.dataset.handRotation = "5";
    source.dataset.objectId = "101";
    Object.defineProperty(source, "offsetWidth", { configurable: true, value: 90 });
    source.matches = vi.fn(() => false);
    source.getBoundingClientRect = () => ({
      bottom: 432,
      height: 126,
      left: 180,
      right: 270,
      top: 306,
      width: 90,
      x: 180,
      y: 306,
      toJSON: () => ({}),
    });
    document.body.appendChild(source);

    const { container } = render(
      <CardPreview cardName="Pithing Needle" handSourceObjectId={101} />,
    );

    const preview = container.querySelector<HTMLElement>("[data-card-preview]");
    expect(preview).not.toBeNull();
    expect(preview?.style.bottom).toBe("0px");
    expect(preview).toHaveClass("pointer-events-none");
    const frame = screen.getByAltText("Pithing Needle").parentElement!;
    // Wide short windows use the fitted frame (66% of the height); phones keep the clamp.
    if (width < 1024) expect(frame).toHaveClass("w-[clamp(190px,18vw,300px)]");
    else expect(Number.parseFloat(frame.parentElement!.style.width)).toBeCloseTo(0.66 * 440 * (488 / 680));
    source.remove();
  });

  it("hands off a stationary blue preview before despawning for direct card drag", async () => {
    const object = battlefieldObject({ zone: "Hand" });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.handTouchActive = "true";
    source.dataset.objectId = String(object.id);
    Object.defineProperty(source, "offsetWidth", { configurable: true, value: 120 });
    source.matches = vi.fn(() => false);
    source.getBoundingClientRect = () => ({
      bottom: 748,
      height: 168,
      left: 220,
      right: 340,
      top: 580,
      width: 120,
      x: 220,
      y: 580,
      toJSON: () => ({}),
    });
    document.body.appendChild(source);
    useUiStore.setState({
      mobileHandGesture: {
        objectId: object.id,
        phase: "preview",
        sourceOrigin: {
          bottom: 748,
          centerX: 280,
          height: 168,
          rotation: 0,
          top: 580,
          width: 120,
        },
        offsetX: 12,
        offsetY: -30,
        playable: true,
        castReady: false,
      },
    });

    const { container } = render(
      <CardPreview
        cardName={object.name}
        objectId={object.id}
        handSourceObjectId={object.id}
      />,
    );

    expect(
      container.querySelector('[data-mobile-hand-preview-state="playable"]'),
    ).toHaveClass("ring-cyan-400");
    expect(
      container.querySelector('[data-mobile-hand-preview-wobble="true"]'),
    ).not.toBeNull();

    act(() => {
      useUiStore.getState().setMobileHandGesture({
        objectId: object.id,
        phase: "drag",
        sourceOrigin: {
          bottom: 748,
          centerX: 280,
          height: 168,
          rotation: 0,
          top: 580,
          width: 120,
        },
        offsetX: 16,
        offsetY: -90,
        playable: true,
        castReady: true,
      });
    });

    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(
      container.querySelector("[data-mobile-hand-preview-wobble]"),
    ).toBeNull();
    await waitFor(() => {
      expect(container.querySelector("[data-card-preview]")).toBeNull();
    });
    source.remove();
  });

  it("uses the normal preview when the matching board hand card is not hovered", () => {
    const object = battlefieldObject({ zone: "Hand" });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = "101";
    source.matches = vi.fn(() => false);
    document.body.appendChild(source);

    const { container } = render(
      <CardPreview
        cardName="Pithing Needle"
        objectId={object.id}
        handSourceObjectId={101}
      />,
    );

    const preview = container.querySelector<HTMLElement>("[data-card-preview]");
    expect(preview).not.toBeNull();
    expect(preview?.style.bottom).toBe("");
    expect(screen.getByAltText("Pithing Needle")).not.toHaveClass(
      "w-[clamp(190px,18vw,300px)]",
    );
    source.remove();
  });

  it("glides the mouse's zoom to the next hand card at full size, from where it was", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1600 });
    const cards = [201, 202].map((id) => battlefieldObject({
      id, zone: "Hand", name: `Card ${id}`, printed_ref: { oracle_id: `oracle-${id}`, face_name: `Card ${id}` },
    }));
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...cards), next_object_id: 203 }),
      spellCosts: {},
    });
    const sources = cards.map((card, index) => {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.objectId = String(card.id);
      source.getBoundingClientRect = () => new DOMRect(700 + 150 * index, 580, 120, 168);
      // jsdom has no pointer: these stand under it.
      source.matches = (selector) => selector === ":hover";
      document.body.append(source);
      return source;
    });
    const preview = (index: number) => (
      <CardPreview cardName={cards[index].name} objectId={cards[index].id} handSourceObjectId={cards[index].id} />
    );
    const zoom = () => document.querySelector<HTMLElement>("[data-card-preview]")!;
    // Where the zoom is painted: its own place plus the transform's shift.
    const painted = () => Number.parseFloat(zoom().style.left)
      + Number.parseFloat(/translateX\(([-\d.]+)px\)/.exec(zoom().style.transform)?.[1] ?? "0");
    // Every frame as it is painted, from the one that paints the change.
    const seen: { x: number; transform: string }[] = [];
    const sample = () => { seen.push({ x: painted(), transform: zoom().style.transform }); };
    try {
      const { rerender } = render(preview(0));
      await waitFor(() => expect(zoom().style.transform).toBe("none"), { timeout: 3000 });
      const from = painted();
      const layer = zoom();

      rerender(preview(1));
      frame.postRender(sample, true);
      // Its place changes in the render and the transform a frame later: at rest only once both have.
      await waitFor(() => {
        expect(seen.length).toBeGreaterThan(3);
        expect(zoom().style.transform).toBe("none");
      }, { timeout: 3000 });

      expect(painted()).toBeCloseTo(from + 150, 0);
      expect(zoom()).toBe(layer);
      // It starts where it was, not at the next card, and never goes back to the small card.
      expect(seen[0].x).toBeCloseTo(from, 0);
      expect(seen.filter(({ transform }) => transform.includes("scale"))).toEqual([]);

      // On to a third card and back in the very frame that starts the glide.
      const start = seen.length;
      const turnedAt: string[] = [];
      const back = () => {
        act(() => rerender(preview(1)));
        turnedAt.push(zoom().style.left);
      };
      act(() => rerender(preview(0)));
      const left = zoom().style.left;
      frame.postRender(back);
      // Not inside `act`: that would hold the turn back until the wait is over.
      await waitFor(() => {
        expect(turnedAt).toHaveLength(1);
        expect(seen.length).toBeGreaterThan(start + 10);
        expect(zoom().style.transform).toBe("none");
      }, { timeout: 3000 });
      expect(turnedAt[0], "the turn back came in that frame").not.toBe(left);
      const steps = seen.slice(start).map(({ x }, i) => Math.abs(x - seen[start + i - 1].x));
      expect(Math.max(...steps), "no frame shows it at another card's place").toBeLessThan(75);
      // It turned back: it rests at the second card and shows that one.
      expect(painted()).toBeCloseTo(from + 150, 0);
      expect(zoom().querySelector('[alt="Card 202"]')).not.toBeNull();
      expect(zoom().querySelector('[alt="Card 201"]')).toBeNull();
    } finally {
      cancelFrame(sample);
      for (const source of sources) source.remove();
    }
  });

  it("keeps the mouse zoom at full size when switching on the first settled frame", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1600 });
    const cards = [201, 202].map((id) => battlefieldObject({ id, zone: "Hand", name: `Card ${id}` }));
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...cards), next_object_id: 203 }),
      spellCosts: {},
    });
    cards.forEach((card, index) => {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.objectId = String(card.id);
      // The zoom is already in place vertically, so its entrance settles when scale does.
      source.getBoundingClientRect = () => new DOMRect(700 + 150 * index, window.innerHeight - 168, 120, 168);
      source.matches = (selector) => selector === ":hover";
      document.body.append(source);
    });
    const preview = (index: number) => (
      <CardPreview cardName={cards[index].name} objectId={cards[index].id} handSourceObjectId={cards[index].id} />
    );
    const manualTiming = MotionGlobalConfig.useManualTiming;
    MotionGlobalConfig.useManualTiming = true;
    const { container, rerender } = render(preview(0));
    const zoom = container.querySelector<HTMLElement>("[data-card-preview]")!;
    const advance = () => { frameData.timestamp += 1000 / 60; };
    const transforms: string[] = [];
    let grew = false;
    let switched = false;
    const sample = () => {
      const transform = zoom.style.transform;
      if (switched) {
        transforms.push(transform);
        if (transforms.length === 45) {
          cancelFrame(sample);
          cancelFrame(advance);
        }
      } else if (transform.includes("scale(")) {
        grew = true;
      } else if (grew && transform === "none") {
        switched = true;
        // Update in this postRender callback, before the frame's completion microtasks.
        act(() => rerender(preview(1)));
      }
    };
    try {
      frame.setup(advance, true);
      frame.postRender(sample, true);
      await waitFor(() => expect(transforms).toHaveLength(45), { timeout: 3000 });
      expect(container.querySelector("[data-card-preview]")).toBe(zoom);
      expect(zoom.querySelector('[alt="Card 202"]')).not.toBeNull();
      expect(transforms.some((transform) => transform.includes("translateX("))).toBe(true);
      expect(transforms.at(-1)).toBe("none");
      expect(transforms.filter((transform) => transform.includes("scale("))).toEqual([]);
    } finally {
      cancelFrame(sample);
      cancelFrame(advance);
      MotionGlobalConfig.useManualTiming = manualTiming;
    }
  });

  it("keeps the mouse zoom on the card it turns back to when the previous glide finishes in that frame", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1600 });
    const cards = [201, 202].map((id) => battlefieldObject({ id, zone: "Hand", name: `Card ${id}` }));
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...cards), next_object_id: 203 }),
      spellCosts: {},
    });
    cards.forEach((card, index) => {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.objectId = String(card.id);
      source.getBoundingClientRect = () => new DOMRect(700 + 150 * index, 580, 120, 168);
      source.matches = (selector) => selector === ":hover";
      document.body.append(source);
    });
    const preview = (index: number) => (
      <CardPreview cardName={cards[index].name} objectId={cards[index].id} handSourceObjectId={cards[index].id} />
    );
    const nextPaint = (elapsed = 16) => new Promise<void>((resolve) => {
      frame.setup(() => { frameData.timestamp += elapsed; });
      frame.postRender(() => resolve());
    });
    const { container, rerender } = render(preview(0));
    const zoom = container.querySelector<HTMLElement>("[data-card-preview]")!;
    const painted = () => Number.parseFloat(zoom.style.left)
      + Number.parseFloat(/translateX\(([-\d.]+)px\)/.exec(zoom.style.transform)?.[1] ?? "0");
    const manualTiming = MotionGlobalConfig.useManualTiming;
    MotionGlobalConfig.useManualTiming = true;
    try {
      await nextPaint();
      await nextPaint();
      await nextPaint(1000);
      expect(zoom.style.transform).toBe("none");
      const first = painted();

      rerender(preview(1));
      await nextPaint();
      await nextPaint();
      expect(painted()).toBeLessThan(first + 150);

      // The rightward spring finishes in update. Move left before that frame
      // paints and before Motion runs the completion microtask for the old x.
      frame.preRender(() => { act(() => rerender(preview(0))); });
      await nextPaint(1000);
      expect(Number.parseFloat(zoom.style.left)).toBe(first);
      expect(painted()).toBeCloseTo(first + 150, 0);

      // Return after Motion has read any queued spring's start, before it ticks.
      frame.preUpdate(() => { act(() => rerender(preview(1))); });
      const returned: number[] = [];
      for (let i = 0; i < 6; i++) {
        await nextPaint();
        returned.push(painted());
      }
      await nextPaint(1000);
      expect(returned).toEqual(Array<number>(6).fill(first + 150));
      expect(zoom.querySelector('[alt="Card 202"]')).not.toBeNull();
    } finally {
      MotionGlobalConfig.useManualTiming = manualTiming;
    }
  });

  function renderMouseZoomGlide() {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1600 });
    const cards = [201, 202, 203].map((id) => battlefieldObject({ id, zone: "Hand", name: `Card ${id}` }));
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...cards), next_object_id: 204 }),
      spellCosts: {},
    });
    const sourceLeft = [700, 850, 900];
    cards.forEach((card, index) => {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.objectId = String(card.id);
      source.getBoundingClientRect = () => new DOMRect(sourceLeft[index], 580, 120, 168);
      source.matches = (selector) => selector === ":hover";
      document.body.append(source);
    });
    const preview = (index: number) => (
      <CardPreview cardName={cards[index].name} objectId={cards[index].id} handSourceObjectId={cards[index].id} />
    );
    const { container, rerender } = render(preview(0));
    const zoom = container.querySelector<HTMLElement>("[data-card-preview]")!;
    const nextPaint = (elapsed = 16) => new Promise<void>((resolve) => {
      frame.setup(() => { frameData.timestamp += elapsed; });
      frame.postRender(() => resolve());
    });
    return { zoom, nextPaint, showCard: (index: number) => rerender(preview(index)) };
  }

  it("carries the moving hand zoom's horizontal speed to a new card and settles there", async () => {
    const manualTiming = MotionGlobalConfig.useManualTiming;
    MotionGlobalConfig.useManualTiming = true;
    try {
      const { zoom, nextPaint, showCard } = renderMouseZoomGlide();
      const painted = () => Number.parseFloat(zoom.style.left)
        + Number.parseFloat(/translateX\(([-\d.]+)px\)/.exec(zoom.style.transform)?.[1] ?? "0");
      const earlySteps = async () => {
        // Give Motion a frame to resolve the new spring's keyframes.
        await nextPaint(1);
        const positions = [painted()];
        for (let i = 0; i < 3; i++) {
          await nextPaint(1);
          positions.push(painted());
        }
        return positions.slice(1).map((x, i) => x - positions[i]);
      };
      await nextPaint();
      await nextPaint();
      await nextPaint(1000);
      expect(zoom.style.transform).toBe("none");
      const first = painted();
      const destination = first + 200;

      showCard(1);
      await nextPaint();
      await nextPaint();
      await nextPaint(24);
      await nextPaint(24);
      const previous = painted();
      await nextPaint(1);
      const beforeSwitch = painted();
      const stepBefore = beforeSwitch - previous;
      expect(beforeSwitch).toBeLessThan(first + 150);
      expect(stepBefore, "the zoom is already moving right").toBeGreaterThan(0.5);

      // The third card starts its glide in postRender while its hold is still
      // queued for the next update. Let that update pass before restarting again.
      frame.preRender(() => { act(() => showCard(2)); });
      await nextPaint(1);
      expect(Number.parseFloat(zoom.style.left)).toBeCloseTo(destination, 1);
      expect(painted(), "the switch frame continues along the old glide").toBeCloseTo(beforeSwitch + stepBefore, 0);

      // Over these first milliseconds the new spring still travels close to
      // the old speed. Starting from rest would barely move in that time.
      const steps = await earlySteps();
      expect(Math.min(...steps), "the retarget keeps its horizontal speed").toBeGreaterThan(stepBefore * 0.75);
      expect(Math.max(...steps)).toBeLessThan(stepBefore * 1.25);

      // Changing speed restarts the spring at the same destination while it is
      // still moving. This restart takes its speed from the live spring.
      const offset = visualElementStore.get(zoom)!.getValue("x")!;
      const retargetSpring = offset.animation;
      expect(retargetSpring).toBeDefined();
      const beforeSpeedChange = painted();
      expect(beforeSpeedChange).toBeLessThan(destination);
      act(() => usePreferencesStore.getState().setAnimationSpeedMultiplier(2));
      await nextPaint(1);
      const stepAtSpeedChange = painted() - beforeSpeedChange;
      expect(stepAtSpeedChange, "the zoom is still moving when the speed changes").toBeGreaterThan(0.5);
      expect(Number.parseFloat(zoom.style.left)).toBeCloseTo(destination, 1);
      expect(offset.animation).toBeDefined();
      expect(offset.animation).not.toBe(retargetSpring);

      const restartedSteps = await earlySteps();
      expect(Math.min(...restartedSteps), "the speed change keeps its horizontal speed").toBeGreaterThan(stepAtSpeedChange * 0.75);
      expect(Math.max(...restartedSteps)).toBeLessThan(stepAtSpeedChange * 1.25);

      await nextPaint(2000);
      expect(painted(), "the restarted glide reaches the third card").toBeCloseTo(destination, 1);
      expect(zoom.style.transform).toBe("none");
      expect(zoom.querySelector('[alt="Card 203"]')).not.toBeNull();
    } finally {
      MotionGlobalConfig.useManualTiming = manualTiming;
    }
  });

  it("stops a detached hand zoom spring when dismissal takes over", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1600 });
    const cards = [201, 202].map((id) => battlefieldObject({ id, zone: "Hand", name: `Card ${id}` }));
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...cards), next_object_id: 203 }),
      spellCosts: {},
    });
    const sourceLeft = [700, 850];
    cards.forEach((card, index) => {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.objectId = String(card.id);
      source.getBoundingClientRect = () => new DOMRect(sourceLeft[index], 580, 120, 168);
      source.matches = (selector) => selector === ":hover";
      document.body.append(source);
    });
    const preview = (index: number) => (
      <CardPreview cardName={cards[index].name} objectId={cards[index].id} handSourceObjectId={cards[index].id} />
    );
    const nextPaint = (elapsed = 16) => new Promise<void>((resolve) => {
      frame.setup(() => { frameData.timestamp += elapsed; });
      frame.postRender(() => resolve());
    });
    const manualTiming = MotionGlobalConfig.useManualTiming;
    MotionGlobalConfig.useManualTiming = true;
    try {
      const { container, rerender } = render(preview(0));
      const zoom = container.querySelector<HTMLElement>("[data-card-preview]")!;
      const offset = visualElementStore.get(zoom)!.getValue("x")!;
      const painted = () => Number.parseFloat(zoom.style.left)
        + Number.parseFloat(/translateX\(([-\d.]+)px\)/.exec(zoom.style.transform)?.[1] ?? "0");
      await nextPaint();
      await nextPaint();
      await nextPaint(1000);
      expect(zoom.style.transform).toBe("none");
      const first = painted();

      rerender(preview(1));
      await nextPaint();
      await nextPaint();
      let detached: typeof offset.animation;
      frame.preRender(() => {
        act(() => rerender(preview(0)));
        // The new spring exists in postRender, before the old one's completion
        // microtask clears the MotionValue's reference to it.
        frame.postRender(() => { detached = offset.animation; });
      });
      await nextPaint(1000);
      expect(detached).toBeDefined();
      expect(offset.animation).toBeUndefined();
      const from = painted();
      expect(from).toBeCloseTo(first + 150, 0);

      // Move the live source so the exit travels right while the abandoned
      // spring would head left. Dismiss before that spring can tick.
      sourceLeft[0] += 270;
      const stop = vi.spyOn(detached!, "stop");
      try {
        rerender(<CardPreview cardName={null} />);
        expect(stop).toHaveBeenCalled();
      } finally {
        stop.mockRestore();
      }
      expect(zoom).toBeInTheDocument();
      expect(Number.parseFloat(zoom.style.left) + offset.get()).toBeCloseTo(from, 0);

      await nextPaint();
      await nextPaint(90);
      expect(zoom.style.transform).toContain("scale(");
      expect(painted()).toBeGreaterThan(from);
      expect(painted()).toBeLessThan(first + 270);

      await nextPaint(1000);
      await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    } finally {
      MotionGlobalConfig.useManualTiming = manualTiming;
    }
  });

  it.each(["from an upright card to a sideways one", "from a sideways card to an upright one"] as const)("keeps the middle of the mouse's zoom where it was in the first frame %s", async (way) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1600 });
    const cards = [[211, "Mountain"], [212, "Bottomless Pool // Locker Room"]].map(([id, name]) => battlefieldObject({
      id: Number(id), zone: "Hand", name: String(name), printed_ref: { oracle_id: `oracle-${id}`, face_name: String(name) },
    }));
    if (way === "from a sideways card to an upright one") cards.reverse();
    previewArt.rotatedOracleId = "oracle-212";
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...cards), next_object_id: 213 }),
      spellCosts: {},
    });
    const sources = cards.map((card, index) => {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.objectId = String(card.id);
      source.getBoundingClientRect = () => new DOMRect(700 + 150 * index, 580, 120, 168);
      // jsdom has no pointer: these stand under it.
      source.matches = (selector) => selector === ":hover";
      document.body.append(source);
      return source;
    });
    const preview = (index: number) => (
      <CardPreview cardName={cards[index].name} objectId={cards[index].id} handSourceObjectId={cards[index].id} />
    );
    const zoom = () => document.querySelector<HTMLElement>("[data-card-preview]")!;
    const width = () => Number.parseFloat(zoom().querySelector<HTMLElement>("[data-hand-preview-frame]")!.parentElement!.style.width);
    const middle = () => Number.parseFloat(zoom().style.left) + width() / 2
      + Number.parseFloat(/translateX\(([-\d.]+)px\)/.exec(zoom().style.transform)?.[1] ?? "0");
    const seen: number[] = [];
    const sample = () => { seen.push(middle()); };
    try {
      const { rerender } = render(preview(0));
      await waitFor(() => expect(zoom().style.transform).toBe("none"), { timeout: 3000 });
      const from = middle();
      const before = width();
      expect(from).toBeCloseTo(760, 0);

      rerender(preview(1));
      frame.postRender(sample, true);
      await waitFor(() => {
        expect(seen.length).toBeGreaterThan(3);
        expect(zoom().style.transform).toBe("none");
      }, { timeout: 3000 });
      expect(middle()).toBeCloseTo(910, 0);
      expect(Math.abs(width() - before), "one face is much wider").toBeGreaterThan(50);
      expect(seen[0]).toBeCloseTo(from, 0);
    } finally {
      cancelFrame(sample);
      for (const source of sources) source.remove();
    }
  });

  it.each([
    ["sideways", 1], ["sideways", 4], ["sideways", 10], ["upright", 1], ["upright", 4], ["upright", 10],
  ] as const)("does not jump when a card at the edge of the screen turns out %s after frame %s of the glide there", async (way, frames) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1600 });
    const cards = [[211, "Mountain"], [212, "Bottomless Pool // Locker Room"]].map(([id, name]) => battlefieldObject({
      id: Number(id), zone: "Hand", name: String(name), printed_ref: { oracle_id: `oracle-${id}`, face_name: String(name) },
    }));
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...cards), next_object_id: 213 }),
      spellCosts: {},
    });
    // The second card is so far left that its zoom stops at the margin, upright or sideways.
    const sources = cards.map((card, index) => {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.objectId = String(card.id);
      source.getBoundingClientRect = () => new DOMRect(index === 0 ? 700 : 20, 580, 120, 168);
      source.matches = (selector) => selector === ":hover";
      document.body.append(source);
      return source;
    });
    // Before its art turns, the second card lies the other way.
    const artOf = { sideways: "oracle-212", upright: null };
    previewArt.rotatedOracleId = artOf[way === "sideways" ? "upright" : "sideways"];
    const preview = (index: number, late = false) => (
      <CardPreview cardName={cards[index].name} objectId={cards[index].id} handSourceObjectId={cards[index].id} faceIndex={late ? 0 : undefined} />
    );
    const zoom = () => document.querySelector<HTMLElement>("[data-card-preview]")!;
    const width = () => Number.parseFloat(zoom().querySelector<HTMLElement>("[data-hand-preview-frame]")!.parentElement!.style.width);
    const middle = () => Number.parseFloat(zoom().style.left) + width() / 2
      + Number.parseFloat(/translateX\(([-\d.]+)px\)/.exec(zoom().style.transform)?.[1] ?? "0");
    const seen: { x: number; width: number; time: number }[] = [];
    let turn = () => {};
    const sample = () => {
      seen.push({ x: middle(), width: width(), time: frameData.timestamp });
      // The test's own clock, so a slow machine doesn't end the glide early. The art turns right
      // behind a painted frame, and the next one is painted at the same time: the glide adds
      // nothing to the difference between the two.
      if (seen.length === frames) turn();
      else frameData.timestamp += 1000 / 60;
    };
    try {
      const { rerender } = render(preview(0));
      await waitFor(() => expect(zoom().style.transform).toBe("none"), { timeout: 3000 });
      turn = () => {
        previewArt.rotatedOracleId = artOf[way];
        act(() => rerender(preview(1, true)));
      };
      MotionGlobalConfig.useManualTiming = true;
      rerender(preview(1));
      frame.postRender(sample, true);
      await waitFor(() => {
        expect(seen.length).toBeGreaterThan(frames + 1);
        expect(zoom().style.transform).toBe("none");
      }, { timeout: 3000 });

      const [before, after] = seen.slice(frames - 1);
      expect(after.time, "both frames are painted at the same time of the glide").toBe(before.time);
      expect(Math.abs(after.width - before.width) / 2, "the face changes its shape between them").toBeGreaterThan(50);
      expect(after.x, "the middle stays where it was").toBeCloseTo(before.x, 0);
      expect(before.x - middle(), "the zoom was still on its way").toBeGreaterThan(50);
      expect(zoom().style.left).toBe("16px");
    } finally {
      MotionGlobalConfig.useManualTiming = false;
      cancelFrame(sample);
      for (const source of sources) source.remove();
    }
  });

  it.each([
    ["is about to put its own zoom back on its place", 20],
    ["is still moving its own zoom", 700],
  ])("puts the mouse's zoom at its own card when a finger's hold %s", async (_, heldLeft) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1600 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 900 });
    const cards = [221, 222].map((id) => battlefieldObject({ id, zone: "Hand", name: `Card ${id}` }));
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...cards), next_object_id: 223 }),
      spellCosts: {},
    });
    const sources = cards.map((card, index) => {
      const source = document.createElement("div");
      source.dataset.handCard = "";
      source.dataset.objectId = String(card.id);
      source.getBoundingClientRect = () => new DOMRect(index === 0 ? heldLeft : 1000, 580, 120, 168);
      source.matches = (selector) => selector === ":hover";
      document.body.append(source);
      return source;
    });
    const preview = (index: number) => (
      <CardPreview cardName={cards[index].name} objectId={cards[index].id} handSourceObjectId={cards[index].id} />
    );
    const zoom = () => document.querySelector<HTMLElement>("[data-card-preview]")!;
    const width = () => Number.parseFloat(zoom().querySelector<HTMLElement>("[data-hand-preview-frame]")!.parentElement!.style.width);
    try {
      act(() => useUiStore.setState({ touchHoldObjectId: 221 }));
      const { rerender } = render(preview(0));
      await waitFor(() => expect(zoom().style.transform).toBe("none"), { timeout: 3000 });
      const heldAt = zoom().style.left;

      // The window gets lower and the finger lifts over a resting mouse, all before the next frame.
      act(() => {
        Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 800 });
        window.dispatchEvent(new Event("resize"));
      });
      act(() => {
        useUiStore.setState({ touchHoldObjectId: null });
        rerender(preview(1));
      });
      // Long enough for the hold's last write to land, then until the zoom rests.
      await act(() => new Promise((resolve) => setTimeout(resolve, 200)));
      await waitFor(() => expect(zoom().style.transform).toBe("none"), { timeout: 3000 });

      expect(zoom().style.left).not.toBe(heldAt);
      expect(Number.parseFloat(zoom().style.left) + width() / 2).toBeCloseTo(1060, 0);
    } finally {
      act(() => useUiStore.setState({ touchHoldObjectId: null }));
      for (const source of sources) source.remove();
    }
  });

  it("reuses one preview layer during rapid hand scrubbing", async () => {
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      writable: true,
      value: 500,
    });
    const first = battlefieldObject({
      id: 101,
      zone: "Hand",
      name: "First Card",
      printed_ref: { oracle_id: "oracle-first", face_name: "First Card" },
    });
    const second = battlefieldObject({
      id: 102,
      zone: "Hand",
      name: "Second Card",
      printed_ref: { oracle_id: "oracle-second", face_name: "Second Card" },
    });
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(first, second),
        next_object_id: 103,
      }),
      spellCosts: {},
    });

    const firstSource = document.createElement("div");
    firstSource.dataset.handCard = "";
    firstSource.dataset.handTouchActive = "true";
    firstSource.dataset.objectId = String(first.id);
    firstSource.getBoundingClientRect = () => ({
      bottom: 748,
      height: 168,
      left: 220,
      right: 340,
      top: 580,
      width: 120,
      x: 220,
      y: 580,
      toJSON: () => ({}),
    });
    const secondSource = firstSource.cloneNode() as HTMLElement;
    secondSource.dataset.objectId = String(second.id);
    secondSource.getBoundingClientRect = () => ({
      ...firstSource.getBoundingClientRect(),
      left: 320,
      right: 440,
      x: 320,
    });
    document.body.append(firstSource, secondSource);

    useUiStore.setState({ inspectedObjectId: first.id });
    const { rerender } = render(
      <CardPreview
        cardName={first.name}
        objectId={first.id}
        handSourceObjectId={first.id}
      />,
    );

    firstSource.removeAttribute("data-hand-touch-active");
    secondSource.dataset.handTouchActive = "true";
    useUiStore.setState({ inspectedObjectId: second.id });
    rerender(
      <CardPreview
        cardName={second.name}
        objectId={second.id}
        handSourceObjectId={second.id}
      />,
    );

    expect(screen.getByAltText("Second Card")).toHaveAttribute(
      "src",
      "oracle-second.png",
    );
    expect(document.querySelectorAll("[data-card-preview]")).toHaveLength(1);
    await waitFor(() => {
      expect(screen.queryByAltText("First Card")).toBeNull();
    });
  });

  it("hides the informational footer without hiding the card art", () => {
    const object = battlefieldObject({
      chosen_attributes: [{ type: "CardName", value: "Lightning Bolt" }],
    });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    usePreferencesStore.setState({ showCardPreviewFooter: false });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });

    render(<CardPreview cardName="Pithing Needle" position={{ x: 20, y: 20 }} />);

    expect(screen.getByAltText("Pithing Needle")).toBeInTheDocument();
    expect(screen.queryByText("Chosen")).not.toBeInTheDocument();
    expect(screen.queryByText("Card name: Lightning Bolt")).not.toBeInTheDocument();
  });

  it("shows a persisted chosen card name for a battlefield permanent", () => {
    const object = battlefieldObject({
      chosen_attributes: [{ type: "CardName", value: "Lightning Bolt" }],
    });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });

    render(<CardPreview cardName="Pithing Needle" position={{ x: 20, y: 20 }} />);

    expect(screen.getByText("Chosen")).toBeInTheDocument();
    expect(screen.getByText("Card name: Lightning Bolt")).toBeInTheDocument();
  });

  it("renders keyword reminder tooltips for battlefield permanents", () => {
    const object = gameObjectFactory.creature(2, 2).onBattlefield().named("Adrix and Nev, Twincasters")
      .params({ keywords: ["Flying", wardTwo], base_keywords: [wardTwo] }).build();
    useGameStore.setState({ gameState: gameStateFactory.withObjects(object).build({
      derived: buildKeywordViews({ [object.id]: [
        { keyword: "Flying", origin: { kind: "granted", source_name: "Jump" } },
        { keyword: wardTwo, origin: { kind: "printed" } },
      ] }),
    }), spellCosts: {} });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });

    render(<CardPreview cardName={object.name} position={{ x: 20, y: 20 }} />);

    expect(screen.getByText("Flying")).toBeInTheDocument();
    expect(screen.getByText("Ward").closest("[aria-describedby]")).not.toBeNull();
    expect(screen.getAllByAltText("2").length).toBeGreaterThan(0);
    expect(screen.getByText(/creatures with flying or reach/)).toBeInTheDocument();
    expect(screen.getByText(/ward cost/)).toBeInTheDocument();
  });

  it.each(keywordMarkerOrigins)("renders $row.origin.kind origin in the preview for $card", ({ card, row, detail, cause, label }) => {
    const object = gameObjectFactory.creature().onBattlefield().named(cause ? "" : card)
      .params({ keywords: [row.keyword], face_down: !!cause, face_down_cause: cause }).build();
    setGameStoreForTest({ gameState: gameStateFactory.withObjects(object).build({
      derived: buildKeywordViews({ [object.id]: [row] }),
    }) });
    const { container } = render(<CardPreview cardName={cause ? "Face-down card" : card}
      objectId={object.id} position={{ x: 20, y: 20 }} />);

    const keywordLabel = screen.getByText(row.keyword === wardTwo ? "Ward" : label);
    expect(keywordLabel).toBeInTheDocument();
    expect(keywordLabel.closest("[aria-describedby]")).toHaveClass(
      row.origin.kind === "printed" || row.origin.kind === "unknown" ? "text-white" : "text-indigo-300",
    );
    if (detail) expect(screen.getByText(detail)).toBeInTheDocument();
    else expect(container).not.toHaveTextContent(/\(from|Printed|Granted/);
  });

  it("combines both battlefield keyword maps in combat-first display order", () => {
    const object = gameObjectFactory.creature(1, 4).onBattlefield().named("Mizzium Meddler")
      .params({ keywords: ["Flash", "Flying", "Lifelink"] }).build();
    setGameStoreForTest({ gameState: gameStateFactory.withObjects(object).build({
      derived: buildKeywordViews(
        { [object.id]: [{ keyword: "Flying", origin: { kind: "granted", source_name: "Jump" } }] },
        { [object.id]: [{ keyword: "Flash", origin: { kind: "printed" } }] },
      ),
    }) });
    render(<CardPreview cardName={object.name} objectId={object.id} position={{ x: 20, y: 20 }} />);
    const flying = screen.getByText("Flying");
    const flash = screen.getByText("Flash");
    expect(flying.compareDocumentPosition(flash) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.getByText("(from Jump)")).toBeInTheDocument();
    expect(screen.queryByText("Lifelink")).not.toBeInTheDocument();
  });

  it("places a keyword marker before each preview keyword without changing its accessible text", () => {
    const protection: Keyword = { Protection: { Color: "Red" } };
    // 3/3: Always Watching gives the 2/2 Knight +1/+1 and vigilance.
    const object = gameObjectFactory.creature(3, 3).onBattlefield().named("Silver Knight")
      .params({ keywords: ["FirstStrike", protection, "Vigilance"], base_keywords: ["FirstStrike", protection], base_power: 2, base_toughness: 2 }).build();
    setGameStoreForTest({ gameState: gameStateFactory.withObjects(object).build({
      derived: buildKeywordViews({ [object.id]: [
        { keyword: "FirstStrike", origin: { kind: "printed" } },
        { keyword: protection, origin: { kind: "printed" } },
        { keyword: "Vigilance", origin: { kind: "granted", source_name: "Always Watching" } },
      ] }),
    }) });
    render(<CardPreview cardName={object.name} objectId={object.id} position={{ x: 20, y: 20 }} />);

    for (const [text, shape] of [
      ["First Strike", "circle"],
      ["Protection from red", "circle"],
      ["Vigilance", "diamond"],
    ] as const) {
      const label = screen.getByText(text);
      const holder = label.parentElement!;
      const marker = holder.querySelector("[data-keyword-icon]")!;
      expect(holder.textContent).toBe(text);
      expect(marker).toHaveAttribute("aria-hidden", "true");
      expect(marker.compareDocumentPosition(label) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      expect(holder.querySelector("[data-marker-shape]")).toHaveAttribute("data-marker-shape", shape);
      expect(holder.querySelector("[aria-hidden='true']")?.contains(marker)).toBe(true);
    }
  });

  it("keeps the raw level of a cloaked Barbarian Class off the board and preview", () => {
    const object = gameObjectFactory.creature(2, 2).onBattlefield().named("Barbarian Class")
      .params({ class_level: 1, face_down: true, face_down_cause: "Cloak" }).build();
    const state = gameStateFactory.withObjects(object).build({
      derived: { battlefield_statuses: { [object.id]: [{ kind: "class_level", level: 2 }] } },
    });
    setGameStoreForTest({ gameState: state });
    const { container } = render(<>
      <PermanentStatuses object={object} />
      <CardPreview cardName={object.name} objectId={object.id} position={{ x: 20, y: 20 }} />
    </>);
    expect(screen.getByRole("button", { name: "Statuses of Face-down card" })).toHaveTextContent("Class level 2");
    expect(container.querySelector(".clip-bookmark")).toHaveTextContent("II");
    act(() => useGameStore.setState({ gameState: { ...state, derived: {} } }));
    expect(screen.queryByRole("button", { name: "Statuses of Face-down card" })).not.toBeInTheDocument();
    expect(container.querySelector(".clip-bookmark")).toBeNull();
  });

  it("renders mana symbols in battlefield preview ability text", () => {
    const object = battlefieldObject({
      abilities: [
        {
          description: "{G}, {T}: Add {G}.",
          effects: [],
          targets: [],
          cost: { type: "Tap" },
          timing: "AnyTime",
          kind: "Activated",
        },
      ],
    });
    useGameStore.setState({
      gameState: gameStateWithObject(object),
      legalActionsByObject: {
        [String(object.id)]: [
          {
            type: "ActivateAbility",
            data: { source_id: object.id, ability_index: 0 },
          },
        ],
      },
      spellCosts: {},
    });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });

    render(<CardPreview cardName="Pithing Needle" position={{ x: 20, y: 20 }} />);

    expect(screen.getByText(/Activate/)).toBeInTheDocument();
    expect(screen.getAllByAltText("T").length).toBeGreaterThan(0);
    expect(screen.getAllByAltText("G").length).toBeGreaterThan(0);
  });

  it("passes token lookup metadata to the mobile preview image hook", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 500 });
    const object = battlefieldObject({
      display_source: "Token",
      name: "Elf Warrior",
      power: 2,
      toughness: 2,
      color: ["Green"],
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Warrior"] },
      token_image_ref: {
        scryfall_id: "token-printing-id",
        scryfall_oracle_id: "token-oracle-id",
        face_name: "Elf Warrior",
        preset_id: "elf-warrior-token",
      },
    });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });

    render(<CardPreview cardName="Elf Warrior" />);

    expect(useCardImage).toHaveBeenCalledWith("Elf Warrior", expect.objectContaining({
      isToken: true,
      tokenFilters: expect.objectContaining({
        colors: ["Green"],
        power: 2,
        subtypes: ["Elf", "Warrior"],
        toughness: 2,
      }),
      tokenImageRef: object.token_image_ref,
    }));
  });
});

// MAJOR-1 (CR 602.5): CardPreview is the SECOND `blocked_abilities` consumer and
// had no coverage before this change. It renders every prohibiting source name via
// preview.fromSource, joined, dropping ids absent from `objects`.
describe("CardPreview blocked abilities", () => {
  function inspectWith(object: GameObject, sources: GameObject[] = []) {
    const gameState = buildGameState({
      objects: buildObjectMap(object, ...sources),
      next_object_id: 999,
      battlefield: [object.id],
      next_timestamp: 2,
    });
    useGameStore.setState({ gameState, spellCosts: {} });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });
    return render(<CardPreview cardName={object.name} position={{ x: 20, y: 20 }} />);
  }

  it("renders both prohibiting source names when two sources block one ability", () => {
    const object = battlefieldObject({
      id: 101,
      name: "Grim Monolith",
      abilities: [
        {
          description: "{T}: draw",
          effects: [],
          targets: [],
          cost: { type: "Tap" },
          timing: "AnyTime",
          kind: "Activated",
        },
      ],
      blocked_abilities: [
        { ability_index: 0, sources: [201, 202], type: "CantBeActivated" },
      ],
    });
    inspectWith(object, [
      buildGameObject({ id: 201, name: "Needle A" }),
      buildGameObject({ id: 202, name: "Needle B" }),
    ]);

    expect(screen.getByText(/\(from Needle A, Needle B\)/)).toBeInTheDocument();
  });

  it("renders a single prohibiting source name", () => {
    const object = battlefieldObject({
      id: 101,
      name: "Grim Monolith",
      abilities: [],
      blocked_abilities: [
        { ability_index: 0, sources: [201], type: "CantBeActivated" },
      ],
    });
    inspectWith(object, [buildGameObject({ id: 201, name: "Needle A" })]);

    expect(screen.getByText(/\(from Needle A\)/)).toBeInTheDocument();
  });

  it("drops a departed source id and renders no fromSource span", () => {
    const object = battlefieldObject({
      id: 101,
      name: "Grim Monolith",
      abilities: [],
      // source 999 is absent from `objects` — the departed-source guard drops it.
      blocked_abilities: [
        { ability_index: 0, sources: [999], type: "Prohibited" },
      ],
    });
    inspectWith(object);

    expect(screen.queryByText(/\(from/)).not.toBeInTheDocument();
  });

  // CR 201.5: the blocked row labels the ability with the engine's own description, which
  // ships `~` as the self-reference token — the same leak the activate read-out above was
  // fixed for. Description is abridged from the reported Kilo board dump (object 110): the
  // engine text continues "Its controller may search their library for a basic land card, put
  // it onto the battlefield, then shuffle." — elided because that tail carries no `~` and so
  // moves neither assertion below.
  it("substitutes ~ with the source name in the blocked-ability read-out", () => {
    const object = battlefieldObject({
      id: 110,
      name: "Ghost Quarter",
      abilities: [
        {
          description: "{T}, Sacrifice ~: Destroy target land.",
          effects: [],
          targets: [],
          cost: { type: "Tap" },
          timing: "AnyTime",
          kind: "Activated",
        },
      ],
      blocked_abilities: [
        { ability_index: 0, sources: [201], type: "CantBeActivated" },
      ],
    });
    const { container } = inspectWith(object, [
      buildGameObject({ id: 201, name: "Needle A" }),
    ]);

    // Reach-guard: proves the row rendered at all, so the negative below is not vacuous.
    expect(container.textContent).toContain("{T}, Sacrifice Ghost Quarter: Destroy target land.");
    expect(container.textContent).not.toContain("~");
  });
});

// Matched pair: the ONLY difference between the two cases is the engine mark, so
// it is the discriminator.
describe("CardPreview unbounded counters", () => {
  // `null` means "a frame that arrived with no `derived.counter_display` at all" — the object's
  // own `counters` map stays populated either way, so a site that fell back to it would show a
  // pill in that case. It must not.
  function inspectPentadPrism(display: ObjectCounterDisplay | null) {
    const object = battlefieldObject({
      id: 409,
      name: "Pentad Prism",
      counters: { charge: 2 },
    });
    const gameState = gameStateWithObject(object);
    gameState.derived = display ? { counter_display: { 409: display } } : {};
    useGameStore.setState({ gameState, spellCosts: {} });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });
    return render(<CardPreview cardName="Pentad Prism" position={{ x: 20, y: 20 }} />);
  }

  it("renders ∞ for a counter the engine marks as unbounded", () => {
    const { container } = inspectPentadPrism({
      pills: [{ counter: "charge", count: 2, magnitude: "Unbounded" }],
    });

    expect(container.textContent).toContain("charge: ∞");
    expect(container.textContent).not.toContain("charge: 2");
  });

  it("renders the finite count when the counter is not marked unbounded", () => {
    // `magnitude` omitted exactly as the engine omits the serde default.
    const { container } = inspectPentadPrism({ pills: [{ counter: "charge", count: 2 }] });

    expect(container.textContent).toContain("charge: 2");
    expect(container.textContent).not.toContain("∞");
  });

  // THE NO-FALLBACK MATCHED PAIR. `counter_display` is the SINGLE authority: an object carrying
  // real counters with no projection entry renders NO row. This is what catches this render site
  // re-introducing `Object.entries(obj.counters)`, and it is worthless without its positive twin
  // — alone it would also pass on a panel that rendered nothing at all.
  it("renders no counter row for an object with counters but no projection entry", () => {
    const { container } = inspectPentadPrism(null);

    expect(container.textContent).not.toContain("charge");
    expect(container.textContent).not.toContain("∞");
  });

  it("renders the row for that SAME object once the projection carries it", () => {
    const { container } = inspectPentadPrism({ pills: [{ counter: "charge", count: 2 }] });

    expect(container.textContent).toContain("charge: 2");
  });

  // LOW: the ∞ row and its TOOLTIP must agree — a badge saying ∞ over a tooltip
  // interpolating the finite count contradicts itself (mirrors ArtCropCard.test.tsx:353).
  it("the ∞ status row's tooltip agrees with the badge", () => {
    const { container } = inspectPentadPrism({
      pills: [{ counter: "charge", count: 2, magnitude: "Unbounded" }],
    });

    // `GameplayTooltip` renders its lines through `createPortal(…, document.body)`, so the
    // summary is NOT inside `container` — query it via `screen`, exactly as the tooltip
    // assertion this mirrors does (ArtCropCard.test.tsx:353-368). `container` still carries
    // the badge, so both halves of the agreement are asserted against their real roots.
    expect(container.textContent).toContain("charge: ∞");
    expect(screen.getByText(/∞ charge counters/i)).toBeInTheDocument();
    expect(screen.queryByText(/2 charge counters/i)).not.toBeInTheDocument();
  });

  // REGRESSION (F2).
  //
  // The engine now publishes a self-sufficient ROW carrying the live count (`0` when absent), so
  // the display renders it without synthesizing anything: the frontend still must NOT invent a
  // counter row the engine did not publish, and it does not — the ENGINE decided this row exists.
  // Pinned end-to-end on the engine side by
  // `loop_counter_growth::plus_one_counter_growth_registers_a_target_the_bearer_does_not_yet_carry`.
  //
  // DISCRIMINATOR: `charge: 2` in the same frame is the paired positive — it proves the finite
  // path still renders finitely, so this is not a component that started drawing ∞ for
  // everything, and it makes the `oil: 0` negative non-vacuous.
  it("renders a marked counter the object does not carry, with count 0 (F2 regression)", () => {
    const { container } = inspectPentadPrism({
      pills: [
        { counter: "oil", count: 0, magnitude: "Unbounded" },
        { counter: "charge", count: 2 },
      ],
    });

    expect(container.textContent).toContain("oil: ∞");
    expect(container.textContent).toContain("charge: 2");
    // The ∞ must not be bought by showing a bogus finite count for a counter that is absent.
    expect(container.textContent).not.toContain("oil: 0");
  });
});

describe("CardPreview activate labels", () => {
  function inspect(object: GameObject, abilityIndexes: number[], text?: Record<number, string>) {
    const state = gameStateFactory.withObjects(object);
    setGameStoreForTest({
      gameState: text ? state.withActivationPreviewText({ [object.id]: text }).build() : state.build(),
      legalActionsByObject: {
        [String(object.id)]: abilityIndexes.map((ability_index) => ({
          type: "ActivateAbility" as const,
          data: { source_id: object.id, ability_index },
        })),
      },
      spellCosts: {},
    });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });
    return render(<CardPreview cardName={object.name} position={{ x: 20, y: 20 }} />);
  }

  it("shows the offered runtime Equip on Millstone alongside its printed cost", () => {
    const millstone = gameObjectFactory.onBattlefield().named("Millstone").build({
      abilities: [{ kind: "Activated", description: "{2}, {T}: Target player mills two cards." }],
    });
    const equip = "Equip {2}: Attach ~ to target creature you control. Activate only as a sorcery.";
    const { container } = inspect(millstone, [0, 1], { 1: equip });

    expect(screen.getByAltText("T")).toBeInTheDocument();
    expect(screen.getByText(/Equip/)).toHaveTextContent(
      ": Attach Millstone to target creature you control. Activate only as a sorcery.",
    );
    expect(screen.getAllByAltText("2")).toHaveLength(2);
    expect(screen.getAllByText(/Activate/)).toHaveLength(2);
    expect(container.textContent).not.toMatch(/~|mills two cards/);

    // The text alone cannot offer Equip outside its timing window.
    setGameStoreForTest({
      gameState: useGameStore.getState().gameState!,
      legalActionsByObject: {
        [millstone.id]: [{ type: "ActivateAbility", data: { source_id: millstone.id, ability_index: 0 } }],
      },
    });
    expect(screen.queryByText(/Equip/)).not.toBeInTheDocument();
    expect(screen.getByAltText("T")).toBeInTheDocument();
  });

  // This checks rendering with the supplied projection. The engine regression proves it supplies slot 1.
  it("shows Bonesplitter’s compact Equip alongside the Treasure ability only while offered", () => {
    const treasure = "{T}, Sacrifice ~: Add one mana of any color";
    const axe = gameObjectFactory.onBattlefield().named("Bonesplitter").build({
      abilities: [{ kind: "Activated", is_mana_ability: true, description: treasure }],
    });
    const { container } = inspect(axe, [0, 1], { 0: treasure, 1: "Equip {1}" });

    expect(screen.getAllByText(/Activate/)).toHaveLength(2);
    expect(screen.getByText(/Equip/)).toContainElement(screen.getByAltText("1"));
    expect(screen.getByText(/Sacrifice Bonesplitter: Add one mana of any color/)).toBeInTheDocument();
    expect(container.textContent).not.toMatch(/Attach|only as a sorcery/);

    setGameStoreForTest({
      gameState: useGameStore.getState().gameState!,
      legalActionsByObject: {
        [axe.id]: [{ type: "ActivateAbility", data: { source_id: axe.id, ability_index: 0 } }],
      },
    });
    expect(screen.getByText(/Activate/)).toHaveTextContent("Sacrifice Bonesplitter: Add one mana of any color");
    expect(screen.queryByText(/Equip/)).not.toBeInTheDocument();
    expect(screen.queryByAltText("1")).not.toBeInTheDocument();
  });

  it("shows Likeness Looter's retained activation including its timing on Grizzly Bears", () => {
    const description = "{X}: ~ becomes a copy of target creature card in your graveyard with mana value X, except it has flying and this ability. Activate only as a sorcery.";
    const bears = gameObjectFactory.onBattlefield().named("Grizzly Bears").build({
      abilities: [{ kind: "Activated", description }],
    });
    const { container } = inspect(bears, [0], { 0: description });

    expect(screen.getByAltText("X")).toBeInTheDocument();
    expect(screen.getByText(/Activate/)).toHaveTextContent(
      ": Grizzly Bears becomes a copy of target creature card in your graveyard with mana value X, except it has flying and this ability. Activate only as a sorcery.",
    );
    expect(container.textContent).not.toContain("~");
  });

  it("shows the Treasure mana effect on Twitching Doll until the engine drops the text", () => {
    const description = "{T}, Sacrifice ~: Add one mana of any color";
    const doll = gameObjectFactory.onBattlefield().named("Twitching Doll").build({
      abilities: [{ kind: "Activated", is_mana_ability: true, description }],
    });
    const { container } = inspect(doll, [0], { 0: description });

    expect(screen.getByAltText("T")).toBeInTheDocument();
    expect(screen.getByText(/Activate/)).toHaveTextContent("Sacrifice Twitching Doll: Add one mana of any color");
    expect(container.textContent).not.toMatch(/~|Spider/);

    const gameState = useGameStore.getState().gameState!;
    setGameStoreForTest({ gameState: { ...gameState, derived: undefined } });
    expect(screen.getByText(/Activate/)).toHaveTextContent(/Sacrifice Twitching Doll$/);
  });

  it("keeps the printed tap cost separate from Paradise Mantle and ignores unoffered slots", () => {
    const granted = "{T}: Add one mana of any color.";
    const spider = "{T}, Sacrifice ~: Create a 2/2 green Spider creature token with reach for each counter on ~. Activate only as a sorcery.";
    const doll = gameObjectFactory.onBattlefield().named("Twitching Doll").build({
      abilities: [
        { kind: "Activated", description: "{T}: Add one mana of any color. Put a nest counter on ~." },
        { kind: "Activated", description: spider },
        { kind: "Activated", description: granted },
      ],
    });
    const { container } = inspect(doll, [0, 2], { 1: spider, 2: granted });

    expect(screen.getAllByText(/Activate/)).toHaveLength(2);
    expect(screen.getAllByAltText("T")).toHaveLength(2);
    expect(screen.getByText(/Add one mana of any color\./)).toBeInTheDocument();
    expect(container.textContent).not.toMatch(/~|Spider|nest counter/);
  });

  // CR 201.5: the engine ships the self-reference as `~`; the hover panel must show the
  // card's own name. Live defect on the reported Kilo board: Pentad Prism read
  // "Activate — Remove a charge counter from ~".
  it("substitutes ~ with the source name in the activate-label list", () => {
    const object = battlefieldObject({
      id: 409,
      name: "Pentad Prism",
      abilities: [
        {
          description: "Remove a charge counter from ~: Add one mana of any color.",
          effects: [], targets: [], cost: { type: "RemoveCounter" },
          timing: "AnyTime", kind: "Activated",
        },
      ],
    });
    const { container } = inspect(object, [0]);

    expect(screen.getByText(/Remove a charge counter from Pentad Prism/)).toBeInTheDocument();
    expect(container.textContent).not.toContain("~");
  });

  // MULTI-AUTHORITY HOSTILE (Identity/Provenance contract 1): two abilities whose cost
  // text differs ONLY by the `~` token. `activateLabels` dedups on `rawLabel`, so
  // substitution must happen BEFORE the dedup or the panel shows two rows that render
  // identically — one of them still carrying a raw `~`.
  it("collapses two rows whose cost text differs only by the ~ token", () => {
    const object = battlefieldObject({
      id: 409,
      name: "Pentad Prism",
      abilities: [
        {
          description: "Remove a charge counter from ~: Add one mana of any color.",
          effects: [], targets: [], cost: { type: "RemoveCounter" },
          timing: "AnyTime", kind: "Activated",
        },
        {
          description: "Remove a charge counter from Pentad Prism: Add {C}.",
          effects: [], targets: [], cost: { type: "RemoveCounter" },
          timing: "AnyTime", kind: "Activated",
        },
      ],
    });
    const { container } = inspect(object, [0, 1]);

    // Pre-fix the two raw labels differ => 2 rows, one showing `~`.
    expect(screen.getAllByText(/Activate/)).toHaveLength(1);
    expect(container.textContent).not.toContain("~");
  });
});

describe("CardPreview card back sleeve", () => {
  // A face-down permanent previews as its owner's sleeve. The lookup is by
  // object id, so it must follow the game the preview was opened in and, once a
  // different game has reused the id, keep the sleeve the preview opened with.
  const sleeve = { type: "Pattern", pattern: "Orbit", color: "#336699" } as const;

  function sleevedState() {
    const object = battlefieldObject({ face_down: true, name: "Pithing Needle" });
    const state = gameStateWithObject(object);
    state.players[0] = { ...state.players[0], sleeve };
    state.card_back_seats = { [object.id]: 0 };
    return { object, state };
  }

  it("shows the owner's sleeve on a face-down permanent's preview", () => {
    const { object, state } = sleevedState();
    useGameStore.setState({ gameState: state, spellCosts: {} });

    render(<CardPreview cardName="Pithing Needle" objectId={object.id} position={{ x: 20, y: 20 }} />);

    expect(screen.getAllByRole("img").some((img) => (img as HTMLImageElement).src.startsWith("data:image/svg+xml"))).toBe(true);
  });

  it("follows a sleeve change in the game it is open in", () => {
    const { object, state } = sleevedState();
    useGameStore.setState({ gameState: state, spellCosts: {}, gameSessionGeneration: 5 });
    const sleeveSrc = () => screen.queryAllByRole("img")
      .map((img) => (img as HTMLImageElement).src)
      .find((src) => src.startsWith("data:image/svg+xml"));

    render(
      <CardPreview cardName="Pithing Needle" objectId={object.id} objectGeneration={5} position={{ x: 20, y: 20 }} />,
    );
    const opened = sleeveSrc();
    expect(opened).toBeDefined();

    // The same game, same generation: the seat's sleeve changes, so the preview shows the new one.
    const changed = sleevedState();
    changed.state.players[0] = { ...changed.state.players[0], sleeve: { type: "Pattern", pattern: "Waves", color: "#cc3333" } };
    act(() => {
      useGameStore.setState({ gameState: changed.state });
    });

    expect(sleeveSrc()).toBeDefined();
    expect(sleeveSrc()).not.toBe(opened);
  });

  it("keeps the sleeve it opened with, not the replacement game's, while the preview closes", () => {
    const { object, state } = sleevedState();
    useGameStore.setState({ gameState: state, spellCosts: {}, gameSessionGeneration: 5 });
    const sleeveSrc = () => screen.queryAllByRole("img")
      .map((img) => (img as HTMLImageElement).src)
      .find((src) => src.startsWith("data:image/svg+xml"));

    render(
      <CardPreview cardName="Pithing Needle" objectId={object.id} objectGeneration={5} position={{ x: 20, y: 20 }} />,
    );
    const opened = sleeveSrc();
    expect(opened).toBeDefined();

    // A new game reuses the id for a card whose seat has a different sleeve.
    const replacement = sleevedState();
    replacement.state.players[0] = { ...replacement.state.players[0], sleeve: { type: "Pattern", pattern: "Waves", color: "#cc3333" } };
    act(() => {
      useGameStore.setState({ gameState: replacement.state, gameSessionGeneration: 6 });
    });

    // The same sleeve, not none and not the replacement's (a different pattern and colour).
    expect(sleeveSrc()).toBe(opened);
  });
});

describe("CardPreview report control through a restore", () => {
  // A closing preview retains the old card, while reports read the current
  // game's turn and mode. Replacing the game dismisses the inspection and clears
  // Alt, but Alt can be pressed again while the preview is still closing: that
  // exiting preview must not offer Report for a game it no longer belongs to.
  const object = battlefieldObject({ id: 409, name: "Walking Ballista" });
  const reports = () => screen.queryAllByRole("button", { name: /report/i });

  it("offers no report on the exiting preview when Alt is pressed after the game was replaced", () => {
    useGameStore.setState({
      gameState: gameStateWithObject(object),
      spellCosts: {},
      gameId: "game-a",
      gameMode: "local",
      gameSessionGeneration: 5,
    });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: true });
    render(<GameCardPreview />);
    // Reach guard: the parsed panel and its Report button show in the game the preview opened in.
    expect(screen.getByText(/Vanilla/)).toBeInTheDocument();
    expect(reports().length).toBeGreaterThan(0);

    act(() => {
      useGameStore.setState({ gameState: gameStateWithObject(object), gameId: "game-b", gameSessionGeneration: 6 });
    });
    // The replacement dismisses the inspection and clears Alt.
    expect(useUiStore.getState().altHeld).toBe(false);
    act(() => useUiStore.setState({ altHeld: true }));

    // The old preview is still on its way out and its parsed panel is showing again, without Report.
    expect(document.querySelector("[data-card-preview]")).not.toBeNull();
    expect(screen.getByText(/Vanilla/)).toBeInTheDocument();
    expect(reports()).toHaveLength(0);
  });
});

// A preview that outlives its game (a restore replaces the game while the preview closes)
// must keep the fields it shows from that game: none of the rows below may switch to the
// replacement game's value for the same object id. One row per battlefield footer field
// exercised here (power and toughness, counters, attack declaration, blocking source's name,
// activate labels); each row changes only that field in the replacement.
describe("CardPreview keeps its battlefield footer fields through a restore", () => {
  const ID = 409;
  const ATTACK = { type: "Player", data: 1 } as const;
  const combat = {
    attackers: [{ object_id: ID, defending_player: 1, attack_target: ATTACK }],
    blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
    pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
    damage_step_index: null, pending_damage: [], regular_damage_done: false,
  };
  const ability = {
    description: "{4}: Put a +1/+1 counter on ~.",
    effects: [], targets: [], cost: { type: "Tap" }, timing: "AnyTime", kind: "Activated",
  } as const;

  type Position = {
    objects: GameObject[];
    pills: ObjectCounterDisplay["pills"];
    attacking: boolean;
    actions: number[];
  };
  const old: Position = {
    objects: [
      battlefieldObject({
        id: ID, name: "Walking Ballista", power: 5, toughness: 6, abilities: [ability],
        blocked_abilities: [{ ability_index: 0, sources: [201], type: "CantBeActivated" }],
      }),
      battlefieldObject({ id: 201, name: "Pithing Needle" }),
    ],
    pills: [{ counter: "+1/+1", count: 1 }],
    attacking: true,
    actions: [0],
  };

  function open(position: Position, gameSessionGeneration = 5) {
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(...position.objects),
        battlefield: position.objects.map((o) => o.id),
        combat: position.attacking ? combat : null,
        derived: {
          counter_display: { [ID]: { pills: position.pills } },
          attack_targets: position.attacking ? { [ID]: ATTACK } : {},
        },
      }),
      legalActionsByObject: {
        [String(ID)]: position.actions.map((ability_index) => ({
          type: "ActivateAbility" as const,
          data: { source_id: ID, ability_index },
        })),
      },
      spellCosts: {},
      gameSessionGeneration,
    });
  }

  const rows: { field: string; kept: RegExp; replacement: Partial<Position> }[] = [
    { field: "power and toughness", kept: /5\/6/, replacement: { objects: [battlefieldObject({ id: ID, name: "Walking Ballista", power: 7, toughness: 8, abilities: [ability], blocked_abilities: old.objects[0].blocked_abilities }), old.objects[1]] } },
    { field: "counters", kept: /\+1\/\+1: 1/, replacement: { pills: [{ counter: "+1/+1", count: 2 }] } },
    { field: "attack declaration", kept: /Attacking/, replacement: { attacking: false } },
    { field: "blocking source's name", kept: /Pithing Needle/, replacement: { objects: [old.objects[0], battlefieldObject({ id: 201, name: "Torpor Orb" })] } },
    { field: "activate labels", kept: /Activate/, replacement: { actions: [] } },
  ];

  it.each(rows)("$field", ({ kept, replacement }) => {
    open(old);
    const { container } = render(
      <CardPreview cardName="Walking Ballista" objectId={ID} objectGeneration={5} position={{ x: 20, y: 20 }} />,
    );
    // Reach guard: the row shows before the restore, so keeping it below is not vacuous.
    expect(container.textContent).toMatch(kept);
    const before = container.textContent;

    act(() => {
      open({ ...old, ...replacement }, 6);
    });

    expect(container.textContent).toBe(before);
  });
});

// The static source behind a P/T bonus lives in two reads of the old game: the attribution map and
// the object map that resolves each reference. The replacement keeps object 301 resolvable as a
// different card, so reading either live changes the footer. Its own legal position: Walking
// Ballista with one +1/+1 counter and its controller's Glorious Anthem: no combat, no prohibition on
// its abilities, and only the activation payable without mana offered.
describe("CardPreview keeps the source behind a P/T bonus through a restore", () => {
  const ID = 409;
  const SOURCE = 301;
  // "Creatures you control get +1/+1."
  const anthem = () => gameObjectFactory.withId(SOURCE).named("Glorious Anthem").enchantment().onBattlefield().params({
    controller: 0, owner: 0,
    static_definitions: [{
      mode: "Continuous", affected: { type: "Typed", type_filters: ["Creature"], controller: "You", properties: [] },
      modifications: [{ type: "AddPower", value: 1 }, { type: "AddToughness", value: 1 }],
    }],
  }).build();
  // "Creature tokens you control get +1/+1 and have vigilance." A different card under the other
  // player: it gives Walking Ballista nothing, so no attribution is published for it.
  const virtue = () => gameObjectFactory.withId(SOURCE).named("Intangible Virtue").enchantment().onBattlefield().params({
    controller: 1, owner: 1,
    static_definitions: [{
      mode: "Continuous",
      affected: { type: "Typed", type_filters: ["Creature"], controller: "You", properties: [{ type: "Token" }] },
      modifications: [{ type: "AddPower", value: 1 }, { type: "AddToughness", value: 1 }, { type: "AddKeyword", keyword: "Vigilance" }],
    }],
  }).build();
  // Walking Ballista's two activated abilities (display fields only: the footer reads their
  // description and cost): "{4}: Put a +1/+1 counter on this creature." and "Remove a +1/+1
  // counter from this creature: It deals 1 damage to any target."
  const abilities = [
    {
      description: "{4}: Put a +1/+1 counter on ~.",
      effects: [], targets: [], cost: { type: "Mana", cost: { type: "Cost", shards: [], generic: 4 } },
      timing: "AnyTime", kind: "Activated",
    },
    {
      description: "Remove a +1/+1 counter from ~: It deals 1 damage to any target.",
      effects: [], targets: [],
      cost: { type: "RemoveCounter", counter_type: { type: "OfType", data: "P1P1" }, count: 1, selection: "SingleObject" },
      timing: "AnyTime", kind: "Activated",
    },
  ] as const;
  // Walking Ballista is printed 0/0 and entered on turn 1 with one +1/+1 counter
  // through its entry replacement (CR 614.1c). The counter adds +1/+1 (CR 122.1a).
  const ballista = (power: number) => gameObjectFactory.withId(ID).named("Walking Ballista").onBattlefield().params({
    card_types: { core_types: ["Artifact", "Creature"], subtypes: ["Construct"] },
    counters: { P1P1: 1 }, power, toughness: power, base_power: 0, base_toughness: 0,
    entered_battlefield_turn: 1, abilities: [...abilities],
  }).build();

  function open(under: "old" | "replacement", gameSessionGeneration: number) {
    const first = under === "old";
    useGameStore.setState({
      gameState: gameStateFactory.withPlayers(0, 1).withObjects(ballista(first ? 2 : 1), first ? anthem() : virtue()).build({
        attribution: first
          ? {
              [String(ID)]: {
                by_layer: {
                  ModifyPT: [0, 1].map((mod_index) => ({ type: "Static" as const, data: { source: SOURCE, def_index: 0, mod_index } })),
                },
              },
            }
          : {},
        derived: { counter_display: { [ID]: { pills: [{ counter: "P1P1", count: 1 }] } } },
      }),
      // No mana is available, so the {4} ability is not offered; removing the counter costs none and is.
      legalActionsByObject: {
        [String(ID)]: [{ type: "ActivateAbility" as const, data: { source_id: ID, ability_index: 1 } }],
      },
      spellCosts: {},
      gameSessionGeneration,
    });
  }
  const preview = (generation: number) => (
    <CardPreview cardName="Walking Ballista" objectId={ID} objectGeneration={generation} position={{ x: 20, y: 20 }} />
  );

  it("keeps the old Glorious Anthem and its +1/+1 on the closing footer", () => {
    open("old", 5);
    const { container } = render(preview(5));
    // Reach guard: the footer shows the bonus and its source before the restore.
    expect(container.textContent).toMatch(/2\/2/);
    expect(container.textContent).toMatch(/\+1\/\+1 from Glorious Anthem/);
    const before = container.textContent;

    act(() => {
      open("replacement", 6);
    });

    expect(container.textContent).toBe(before);
  });

  it("shows the replacement game's P/T and attribution on a fresh inspection", () => {
    open("old", 5);
    open("replacement", 6);
    const { container } = render(preview(6));

    // One counter and no bonus: 1/1, and neither card is named as a source.
    expect(container.textContent).toMatch(/1\/1/);
    expect(container.textContent).not.toMatch(/2\/2|Glorious Anthem|Intangible Virtue/);
  });
});

describe("CardPreview nameless permanent", () => {
  // CR 709.5: a permanent with a shared type line doesn't have the name of a
  // half it hasn't unlocked, and CR 709.5d gives a copy of a Room neither
  // unlocked designation — so it has no name at all. The hover must still
  // answer with the card. An empty name is a real permanent; only `null`
  // means "there is nothing to preview".
  function namelessRoomCopy(overrides: Partial<GameObject> = {}): GameObject {
    return battlefieldObject({
      name: "",
      printed_ref: { oracle_id: "greenhouse-oracle-id", face_name: "Greenhouse" },
      ...overrides,
    });
  }

  it("previews a battlefield permanent whose name is empty", () => {
    const object = namelessRoomCopy();
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });

    const { container } = render(
      <CardPreview cardName="" objectId={object.id} position={{ x: 20, y: 20 }} />,
    );

    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    // The identity the art is resolved FROM is the object's `printed_ref`,
    // never the name — the empty name reaches the hook untouched beside it.
    expect(useCardImage).toHaveBeenCalledWith(
      "",
      expect.objectContaining({
        oracleId: "greenhouse-oracle-id",
        faceName: "Greenhouse",
      }),
    );
    expect(container.querySelector("img")?.getAttribute("src")).toBe(
      "greenhouse-oracle-id.png",
    );
  });

  it("measures a hand origin for a nameless card the same way", () => {
    // The hand-origin gate asks the same question as the render gate. Left
    // asking for truthiness it withholds `measuredHandOrigin`, and the preview
    // never mounts — the same defect on the other branch.
    const object = namelessRoomCopy({ zone: "Hand" });
    useGameStore.setState({ gameState: gameStateWithObject(object), spellCosts: {} });
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.handRotation = "-4";
    source.dataset.objectId = String(object.id);
    Object.defineProperty(source, "offsetWidth", { configurable: true, value: 120 });
    source.matches = vi.fn((selector) => selector === ":hover");
    source.getBoundingClientRect = () => ({
      bottom: 748, height: 168, left: 220, right: 340, top: 580, width: 120,
      x: 220, y: 580, toJSON: () => ({}),
    });
    document.body.appendChild(source);

    const { container } = render(
      <CardPreview cardName="" objectId={object.id} handSourceObjectId={object.id} />,
    );

    const preview = container.querySelector<HTMLElement>("[data-card-preview]");
    expect(preview).not.toBeNull();
    expect(preview?.style.bottom).toBe("0px");
    source.remove();
  });
});

describe("CardPreview chosen player", () => {
  afterEach(() => {
    useMultiplayerStore.setState({ playerNames: new Map(), activePlayerId: null });
  });

  function previewChosenPlayer(seat: PlayerId, names: [PlayerId, string][], gameMode: "online" | "spectate" = "online") {
    const object = battlefieldObject({
      name: "True-Name Nemesis",
      chosen_attributes: [{ type: "Player", value: seat }],
    });
    useMultiplayerStore.setState({ playerNames: new Map(names) });
    useGameStore.setState({ gameState: gameStateWithObject(object), gameMode, spellCosts: {} });
    useUiStore.setState({ inspectedObjectId: object.id, altHeld: false });
    render(<CardPreview cardName="True-Name Nemesis" position={{ x: 20, y: 20 }} />);
  }

  it.each<{ row: string; seat: PlayerId; names: [PlayerId, string][]; gameMode?: "spectate"; shown: string }>([
    { row: "another player by name", seat: 2, names: [[0, "Ann"], [1, "Bob"], [2, "Cy"]], shown: "Player: Cy" },
    { row: "the viewer as You", seat: 0, names: [[0, "Ann"], [1, "Bob"]], shown: "Player: You" },
    { row: "seat 0 by name to a spectator", seat: 0, names: [[0, "Ann"], [1, "Bob"]], gameMode: "spectate", shown: "Player: Ann" },
    { row: "a player without a name by seat, from 1", seat: 1, names: [], shown: "Player: Opp 2" },
    { row: "a player without a name to a spectator", seat: 0, names: [], gameMode: "spectate", shown: "Player: Seat 1" },
    { row: "one of two players with the same name", seat: 2, names: [[0, "Ann"], [1, "Bob"], [2, "Bob"]], shown: "Player: Bob (Seat 3)" },
    { row: "a name in braces as it is written", seat: 1, names: [[0, "Ann"], [1, "{W}"]], shown: "Player: {W}" },
  ])("shows $row", ({ seat, names, gameMode, shown }) => {
    previewChosenPlayer(seat, names, gameMode);
    expect(screen.getByText(shown)).toBeInTheDocument();
  });

  it("follows the viewer's seat", () => {
    useMultiplayerStore.setState({ activePlayerId: 1 });
    previewChosenPlayer(1, [[0, "Ann"], [1, "Bob"]]);
    expect(screen.getByText("Player: You")).toBeInTheDocument();
    cleanup();

    previewChosenPlayer(0, [[0, "Ann"], [1, "Bob"]]);
    expect(screen.getByText("Player: Ann")).toBeInTheDocument();
  });

  it("shows a name that arrives while the preview is open", () => {
    previewChosenPlayer(1, []);
    expect(screen.getByText("Player: Opp 2")).toBeInTheDocument();
    act(() => useMultiplayerStore.setState({ playerNames: new Map([[1, "Bob"]]) }));
    expect(screen.getByText("Player: Bob")).toBeInTheDocument();
  });
});

describe("CardPreview attack target flag", () => {
  const ATTACKER = 100;
  const NON_ATTACKER = 300;

  afterEach(() => {
    // The spectator row sets `gameMode`; a leaked "spectate" would suppress every
    // second-person assertion in the rows that follow.
    useGameStore.setState({ gameMode: null });
  });

  /** `projected` is the engine's `attack_targets` entry; `null` models an ended relation. */
  function previewAttacker(
    previewed: number,
    attackTarget: AttackTarget,
    defendingPlayer: PlayerId,
    projected: AttackTarget | null = attackTarget,
  ) {
    const objects = [
      battlefieldObject({ id: ATTACKER, name: "Grizzly Bears" }),
      battlefieldObject({
        id: NON_ATTACKER,
        name: "Pithing Needle",
        chosen_attributes: [{ type: "CardName", value: "Lightning Bolt" }],
      }),
      battlefieldObject({ id: 201, name: "Jace Beleren", controller: 0, owner: 0 }),
      battlefieldObject({ id: 202, name: "Jace Beleren", controller: 2, owner: 2 }),
      battlefieldObject({ id: 203, name: "Invasion of Kaldheim", controller: 0, owner: 0 }),
    ];
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(...objects),
        battlefield: objects.map((o) => o.id),
        combat: {
          attackers: [
            { object_id: ATTACKER, defending_player: defendingPlayer, attack_target: attackTarget },
          ],
          blocker_assignments: {},
          blocker_to_attacker: {},
          blockers_declared_by: [],
          pending_blocker_declaration_events: [],
          damage_assignments: {},
          first_strike_done: false,
          damage_step_index: null,
          pending_damage: [],
          regular_damage_done: false,
        },
        derived: { attack_targets: projected ? { [ATTACKER]: projected } : {} },
      }),
      spellCosts: {},
    });
    useUiStore.setState({ inspectedObjectId: previewed, altHeld: false });
    render(<CardPreview cardName="Grizzly Bears" position={{ x: 20, y: 20 }} />);
  }

  it("flags an attack on the viewer's planeswalker", () => {
    previewAttacker(ATTACKER, { type: "Planeswalker", data: 201 }, 0);
    expect(screen.getByText("⚔ Attacking your planeswalker Jace Beleren")).toBeInTheDocument();
  });

  it("flags an attack on the viewer", () => {
    previewAttacker(ATTACKER, { type: "Player", data: 0 }, 0);
    expect(screen.getByText("⚔ Attacking you")).toBeInTheDocument();
  });

  it("names another player, and that player's planeswalker", () => {
    previewAttacker(ATTACKER, { type: "Player", data: 2 }, 2);
    expect(screen.getByText("⚔ Attacking Opp 3")).toBeInTheDocument();
    cleanup();

    previewAttacker(ATTACKER, { type: "Planeswalker", data: 202 }, 2);
    expect(screen.getByText("⚔ Attacking Opp 3's planeswalker Jace Beleren")).toBeInTheDocument();
  });

  it("addresses a spectator in the third person, though seat 0 is their resolved id", () => {
    // `usePlayerId()` answers seat 0 in spectate mode, so only the spectator gate keeps the
    // viewer-relative arms from telling a spectator that seat 0's attackers target them.
    useGameStore.setState({ gameMode: "spectate" });
    previewAttacker(ATTACKER, { type: "Player", data: 0 }, 0);
    expect(screen.getByText("⚔ Attacking Opp 1")).toBeInTheDocument();
    expect(screen.queryByText("⚔ Attacking you")).toBeNull();
    cleanup();

    previewAttacker(ATTACKER, { type: "Planeswalker", data: 201 }, 0);
    expect(screen.getByText("⚔ Attacking Opp 1's planeswalker Jace Beleren")).toBeInTheDocument();
    expect(screen.queryByText(/your planeswalker/)).toBeNull();
  });

  it("reads the engine's current target: a planeswalker removed from combat is not named", () => {
    // CR 506.4c: the declared target still names Jace, but the engine dropped the relation, so the
    // creature is attacking without attacking any player, planeswalker, or battle.
    previewAttacker(ATTACKER, { type: "Planeswalker", data: 202 }, 2, null);
    expect(
      screen.getByText("⚔ Attacking, but not any player, planeswalker, or battle"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Jace Beleren/)).toBeNull();
    cleanup();

    // Positive sibling: the same declaration while the relation is live names the planeswalker.
    previewAttacker(ATTACKER, { type: "Planeswalker", data: 202 }, 2);
    expect(screen.getByText("⚔ Attacking Opp 3's planeswalker Jace Beleren")).toBeInTheDocument();
  });

  it("names the battle being attacked", () => {
    previewAttacker(ATTACKER, { type: "Battle", data: 203 }, 1);
    expect(screen.getByText("⚔ Attacking battle Invasion of Kaldheim")).toBeInTheDocument();
  });

  it("shows no flag on a creature that is not attacking", () => {
    previewAttacker(NON_ATTACKER, { type: "Player", data: 0 }, 0);
    // Reach guard: the info panel rendered for the previewed object.
    expect(screen.getByText("Card name: Lightning Bolt")).toBeInTheDocument();
    expect(screen.queryByText(/Attacking/)).toBeNull();
  });
});

it("retires the exact NEO 34 front before independently loading the back", () => {
  const oracleId = "9d9b52b2-2edc-4f7f-a8d9-e024b1398847";
  const printingId = "a11a33ae-e7fa-4bd4-8cd8-3a3239a29bcc";
  const printing = { set_code: "neo", collector_number: "34", resolved_finish: { foil: "standard" } } as const;
  const frontName = "The Restoration of Eiganjo";
  const backName = "Architect of Restoration";
  const url = (side: string) => `https://cards.scryfall.io/normal/${side}/a/1/${printingId}.jpg?1783923920`;
  const front = battlefieldObject({ name: frontName, printing, printed_ref: { oracle_id: oracleId, face_name: frontName } });
  const back = battlefieldObject({ name: backName, printed_ref: { oracle_id: oracleId, face_name: backName } });
  const object = { ...front, back_face: back };
  useGameStore.setState({ gameState: gameStateWithObject(object) });
  const advance = vi.fn();
  const mock = vi.mocked(useCardImage);
  const previous = mock.getMockImplementation()!;
  mock.mockImplementation((name, options) => {
    if (!options?.ownerPrinting) return previous(name, options);
    const faceIndex = options.faceIndex ?? 0;
    const src = url(faceIndex === 1 ? "back" : "front");
    return {
      src, isLoading: false, isRotated: false, isFlip: false, advanceFailedSource: advance,
      ownerFace: { oracleId, printingId, faceIndex, generation: name, printing: options.ownerPrinting, source: { kind: "remote", src } },
    };
  });
  const load = (node: HTMLElement, src: string) => {
    Object.defineProperties(node, {
      decode: { value: undefined },
      currentSrc: { value: src }, complete: { value: true },
      naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
    });
    fireEvent.load(node);
  };
  try {
    const { container } = render(<CardPreview cardName={frontName} objectId={object.id} backFaceName={backName} position={{ x: 20, y: 20 }} />);
    const frontImage = screen.getByAltText(frontName);
    expect(frontImage).toHaveAttribute("src", url("front"));
    load(frontImage, url("front"));
    expect(frontImage.nextElementSibling).toHaveAttribute("data-card-foil", "standard");
    fireEvent.keyDown(window, { key: "Control" });
    const backImage = screen.getByAltText(backName);
    expect(backImage).toHaveAttribute("src", url("back"));
    expect(container.querySelector("[data-card-foil]")).toBeNull();
    fireEvent.load(frontImage);
    fireEvent.error(frontImage);
    expect(advance).not.toHaveBeenCalled();
    expect(container.querySelector("[data-card-foil]")).toBeNull();
    load(backImage, url("back"));
    fireEvent.error(frontImage);
    expect(backImage.nextElementSibling).toHaveAttribute("data-card-foil", "standard");
  } finally {
    mock.mockImplementation(previous);
  }
});

it.each(["modal", "compact"] as const)("paints the admitted face in the mobile %s preview", (mobileLayout) => {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 500 });
  const name = "Eternal Witness";
  const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const src = `https://cards.scryfall.io/normal/front/3/9/${printingId}.jpg?1783915632`;
  const printing = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } } as const;
  const object = battlefieldObject({ name, printing, printed_ref: { oracle_id: oracleId, face_name: name } });
  useGameStore.setState({ gameState: gameStateWithObject(object) });
  const mock = vi.mocked(useCardImage);
  const previous = mock.getMockImplementation()!;
  mock.mockImplementation((cardName, options) => options?.ownerPrinting ? {
    src, isLoading: false, isRotated: false, isFlip: false,
    ownerFace: { printing: options.ownerPrinting, oracleId, printingId, faceIndex: 0, generation: printingId, source: { kind: "remote", src } },
  } : previous(cardName, options));
  try {
    const { container, unmount } = render(<CardPreview cardName={name} objectId={object.id} mobileLayout={mobileLayout} />);
    const image = screen.getByAltText(name);
    expect(image).toHaveAttribute("src", src);
    expect(container.querySelector("[data-card-foil]")).toBeNull();
    Object.defineProperties(image, {
      decode: { value: undefined }, currentSrc: { value: src }, complete: { value: true },
      naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
    });
    fireEvent.load(image);
    expect(image.nextElementSibling).toHaveAttribute("data-card-foil", "standard");
    unmount();
    expect(image).not.toBeInTheDocument();
    expect(container.querySelector("[data-card-foil]")).toBeNull();
  } finally {
    mock.mockImplementation(previous);
  }
});

describe("battlefield preview scrolling", () => {
  afterEach(() => { vi.unstubAllGlobals(); });

  it("pages only overflowing info and keeps wheel input on the inspected permanent", () => {
    // The test DOM has no layout. Trigger the same observation as a window resize.
    let measure: () => void;
    vi.stubGlobal("ResizeObserver", class {
      constructor(callback: () => void) { measure = callback; }
      observe() {}
      disconnect() {}
    });
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const object = battlefieldObject();
    useGameStore.setState({ gameState: gameStateWithObject(object) });
    const { container, unmount } = render(
      <>
        <div data-permanent-card={object.id} />
        <div role="region" tabIndex={0} aria-label="Game log" className="overflow-y-auto" />
        <div role="dialog" tabIndex={-1}><div data-permanent-card={object.id} /></div>
        <div role="alertdialog"><button>Concede</button></div>
        <div style={{ overflowY: "auto" }}><button>Log filter</button></div>
        <input />
        <CardPreview cardName={object.name} objectId={object.id} dockSide />
      </>,
    );
    const info = container.querySelector<HTMLElement>("[data-preview-info]")!;
    expect(info).toBeInTheDocument();
    Object.defineProperties(info, {
      clientHeight: { value: 100 },
      scrollHeight: { value: 350 },
    });
    const resize = (height: number) => {
      Object.defineProperty(info.parentElement, "clientHeight", { value: height, configurable: true });
      act(() => measure());
    };
    resize(120);
    expect(screen.getByText("PgUp / PgDn")).toBeVisible();
    const page = (key: string) => fireEvent.keyDown(window, { key, shiftKey: true });
    expect(page("PageDown")).toBe(false);
    expect(info.scrollTop).toBeGreaterThan(0);
    expect(info.scrollTop).toBeLessThanOrEqual(100);
    expect(page("PageUp")).toBe(false);
    expect(info.scrollTop).toBe(0);
    const log = screen.getByRole("region", { name: "Game log" });
    const filter = screen.getByRole("button", { name: "Log filter" });
    Object.defineProperty(filter.parentElement, "scrollHeight", { value: 200 });
    const drawer = screen.getByRole("dialog");
    for (const control of [log, filter, screen.getByRole("button", { name: "Concede" }), drawer]) {
      act(() => control.focus());
      expect(fireEvent.keyDown(control, { key: "PageDown" })).toBe(true);
      expect(fireEvent.keyDown(control, { key: "PageUp" })).toBe(true);
      expect(info.scrollTop).toBe(0);
      expect(screen.queryByText("PgUp / PgDn")).toBeNull();
    }
    act(() => drawer.blur());
    expect(screen.getByText("PgUp / PgDn")).toBeVisible();
    expect(fireEvent.keyDown(screen.getByRole("textbox"), { key: "PageDown" })).toBe(true);
    expect(fireEvent.keyDown(window, { key: "PageDown", ctrlKey: true })).toBe(true);
    const wheel = (target: Element) => fireEvent.wheel(target, { deltaY: 40, cancelable: true });
    expect(wheel(document.body)).toBe(true);
    expect(wheel(drawer.querySelector("[data-permanent-card]")!)).toBe(true);
    expect(info.scrollTop).toBe(0);
    const source = container.querySelector("[data-permanent-card]")!;
    expect(wheel(source)).toBe(false);
    expect(info.scrollTop).toBe(40);
    expect(wheel(info)).toBe(false);
    expect(info.scrollTop).toBe(80);
    resize(350);
    expect(screen.queryByText("PgUp / PgDn")).toBeNull();
    expect(page("PageDown")).toBe(true);
    expect(wheel(source)).toBe(true);
    resize(120);
    unmount();
    expect(page("PageUp")).toBe(true);
  });

  it("pages from the dialog whose card opened the preview unless its focused part scrolls", () => {
    const measures: Array<() => void> = [];
    vi.stubGlobal("ResizeObserver", class {
      constructor(callback: () => void) { measures.push(callback); }
      observe() {}
      disconnect() {}
    });
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const object = battlefieldObject();
    useGameStore.setState({ gameState: gameStateWithObject(object) });
    const { container } = render(
      <>
        {/* A dialog that contains focus stops key events at its own edge. */}
        <div role="dialog" tabIndex={-1} onKeyDown={(event) => event.stopPropagation()}>
          <button>Decline</button>
          <div style={{ overflowY: "auto" }}><button data-card-hover="">Card</button></div>
        </div>
        <div role="alertdialog"><button>Concede</button></div>
        <CardPreview cardName={object.name} objectId={object.id} />
      </>,
    );
    const info = container.querySelector<HTMLElement>("[data-preview-info]")!;
    Object.defineProperties(info, { clientHeight: { value: 100 }, scrollHeight: { value: 350 } });
    Object.defineProperty(info.parentElement, "clientHeight", { value: 120 });
    act(() => measures.forEach((measure) => measure()));
    const dialog = screen.getByRole("dialog");
    const card = screen.getByRole("button", { name: "Card" });
    const press = (control: HTMLElement) => {
      act(() => { control.blur(); control.focus(); });
      info.scrollTop = 0;
      fireEvent.keyDown(control, { key: "PageDown" });
      return { paged: info.scrollTop > 0, hint: screen.queryByText("PgUp / PgDn") != null };
    };
    // The pointer is on a battlefield card: the dialog keeps its keys.
    expect(press(dialog)).toEqual({ paged: false, hint: false });

    // jsdom has no pointer, so answer the browser's hover test for it.
    const query = document.querySelector.bind(document);
    let hovered: Element = card;
    const hover = vi.spyOn(document, "querySelector").mockImplementation((selector: string) =>
      selector === "[data-card-hover]:hover" ? hovered : query(selector));
    const pages = { paged: true, hint: true };
    expect(press(dialog)).toEqual(pages);
    expect(press(screen.getByRole("button", { name: "Decline" }))).toEqual(pages);
    // Another dialog, and a part of this one that scrolls, still own the keys.
    expect(press(screen.getByRole("button", { name: "Concede" }))).toEqual({ paged: false, hint: false });
    expect(press(card)).toEqual(pages);
    Object.defineProperty(card.parentElement, "scrollHeight", { value: 200 });
    expect(press(card)).toEqual({ paged: false, hint: false });
    // Moving onto the info itself doesn't hand the keys back.
    hovered = info;
    expect(press(dialog)).toEqual(pages);
    hover.mockRestore();
  });
});

describe("responsive preview ceiling", () => {
  it("repositions an open desktop preview using the scaled face on resize and visible resume", () => {
    const width = Object.getOwnPropertyDescriptor(window, "innerWidth");
    const height = Object.getOwnPropertyDescriptor(window, "innerHeight");
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    const size = (w: number, h: number) => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: w });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: h });
    };
    try {
      size(1920, 1080);
      usePreferencesStore.setState({ showCardPreviewFooter: false, animationSpeedMultiplier: 0 });
      const { container } = render(<CardPreview cardName="Pithing Needle" dockSide dockPosition="middle-right" />);
      const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
      const offset = () => Number(preview.style.top.match(/- ([\d.]+)px/)?.[1]);
      expect(offset()).toBeCloseTo(330.4);
      act(() => { size(2560, 1440); window.dispatchEvent(new Event("resize")); });
      expect(offset()).toBeCloseTo(440.5333333333);
      hidden.mockReturnValue(true);
      act(() => { size(3840, 2160); document.dispatchEvent(new Event("visibilitychange")); });
      expect(offset()).toBeCloseTo(440.5333333333);
      hidden.mockReturnValue(false);
      act(() => document.dispatchEvent(new Event("visibilitychange")));
      expect(offset()).toBeCloseTo(660.8);
    } finally {
      hidden.mockRestore();
      if (width) Object.defineProperty(window, "innerWidth", width);
      else Reflect.deleteProperty(window, "innerWidth");
      if (height) Object.defineProperty(window, "innerHeight", height);
      else Reflect.deleteProperty(window, "innerHeight");
    }
  });
});
