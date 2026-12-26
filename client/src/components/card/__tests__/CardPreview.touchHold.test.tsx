import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameObject } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { CardPreview } from "../CardPreview.tsx";

const previewArt = vi.hoisted(() => ({ rotated: false, loading: false }));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((cardName: string) => ({
    src: previewArt.loading ? null : `${cardName}.png`,
    isLoading: previewArt.loading,
    isRotated: previewArt.rotated,
    isFlip: false,
  })),
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: (name: string | null) => (name == null ? null : []),
  useCardRulings: () => [],
}));

function cardIn(zone: GameObject["zone"], name = "Pithing Needle"): GameObject {
  return buildGameObject({ id: 101, card_id: 1, zone, name });
}

function loadCard(object: GameObject) {
  useGameStore.setState({
    gameState: buildGameState({
      objects: buildObjectMap(object),
      next_object_id: 102,
      battlefield: object.zone === "Battlefield" ? [object.id] : [],
      next_timestamp: 2,
    }),
    gameSessionGeneration: 0,
  });
}

function setViewport(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: height });
}

/** The hold's card frame: the outer container width less its 1px border each side. */
function faceBox(container: HTMLElement) {
  const face = container.querySelector<HTMLElement>("[data-preview-face]");
  expect(face).not.toBeNull();
  const holder = face!.parentElement!;
  return { face: face!, width: Number.parseFloat(holder.style.width) - 2 };
}

afterEach(() => {
  cleanup();
  document.documentElement.style.removeProperty("--safe-left");
  document.documentElement.style.removeProperty("--safe-bottom");
  document.querySelectorAll("[data-hand-card]").forEach((node) => node.remove());
  vi.clearAllMocks();
  previewArt.rotated = false;
  previewArt.loading = false;
  setViewport(1280, 768);
  useGameStore.setState({ gameState: null, gameId: null, gameMode: null, spellCosts: {}, gameSessionGeneration: 0 });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, showCardPreviewFooter: true });
  useUiStore.getState().dismissPreview();
});

describe("CardPreview touch hold", () => {
  it.each([
    { name: "portrait phone", width: 390, height: 844, drawn: 337.6 * 0.85 },
    { name: "portrait tablet", width: 820, height: 1180, drawn: 354 * 0.85 },
    { name: "landscape phone", width: 844, height: 390, drawn: 239.5714286 * 0.85 },
    { name: "landscape tablet", width: 1180, height: 820, drawn: 410 * 0.85 },
  ])("bottom-anchors and sizes a $name hold from the viewport", ({ width, height, drawn }) => {
    setViewport(width, height);
    const object = cardIn("Hand");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} handSourceObjectId={object.id} />);

    const preview = container.querySelector<HTMLElement>("[data-card-preview]");
    expect(preview).not.toBeNull();
    expect(preview).toHaveClass("pointer-events-none");
    expect(Number.parseFloat(preview!.style.left)).toBeCloseTo((width - drawn - 2) / 2, 5);
    expect(preview!.style.bottom).toBe("0px");
    expect(preview!.style.top).toBe("");

    const { width: drawnWidth } = faceBox(container);
    expect(drawnWidth).toBeCloseTo(drawn, 5);
  });

  it.each(["Hand", "Graveyard"] as const)("keeps a double-faced %s hold in the held view, without the tap overlay", (zone) => {
    const object = cardIn(zone, "Delver of Secrets");
    loadCard(object);
    const preview = (
      <CardPreview
        cardName={object.name}
        backFaceName="Insectile Aberration"
        objectId={object.id}
        handSourceObjectId={zone === "Hand" ? object.id : undefined}
        touchInspection
      />
    );
    useUiStore.getState().beginTouchHold(object.id);
    const held = render(preview);
    expect(held.container.querySelector("[data-card-preview]")).toHaveClass("pointer-events-none");
    expect(screen.queryByRole("button", { name: /Flip/ })).not.toBeInTheDocument();
    held.unmount();

    // The same inspection with no finger holding the card takes taps.
    act(() => useUiStore.getState().endTouchHold(object.id));
    render(preview);
    expect(screen.getByRole("button", { name: /Flip/ })).toBeInTheDocument();
  });

  it.each([
    ["Hand", true], ["Hand", false], ["Graveyard", true], ["Graveyard", false],
  ] as const)("anchors a %s hold above the bottom inset with footer %s", (zone, footer) => {
    setViewport(390, 844);
    document.documentElement.style.setProperty("--safe-bottom", "34px");
    usePreferencesStore.setState({ showCardPreviewFooter: footer });
    const object = cardIn(zone);
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);
    const { container } = render(
      <CardPreview cardName={object.name} objectId={object.id} handSourceObjectId={zone === "Hand" ? object.id : undefined} />,
    );
    expect(container.querySelector<HTMLElement>("[data-card-preview]")!.style.bottom).toBe("34px");
  });

  it("swaps the long side for a rotated (landscape-art) face", () => {
    setViewport(390, 844);
    previewArt.rotated = true;
    const object = cardIn("Hand");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} handSourceObjectId={object.id} />);

    const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
    // 56% of 844 is the LONG side (472.64), but 90vw of 390 (351) caps the width.
    const { face, width: drawnWidth } = faceBox(container);
    expect(drawnWidth).toBeCloseTo(351 * 0.85, 5);
    expect(face.style.aspectRatio).toBe("7 / 5");
    expect(preview.style.bottom).toBe("0px");
  });

  it("keeps the 90vw width cap without distorting the card", () => {
    setViewport(320, 1400);
    const object = cardIn("Hand");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} handSourceObjectId={object.id} />);

    const { width: drawnWidth } = faceBox(container);
    expect(drawnWidth).toBeCloseTo(288 * 0.85, 5);
  });

  it("centres a held exile/graveyard wing, which has no hand-source measurement", () => {
    setViewport(820, 1180);
    const object = cardIn("Exile");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} />);

    const preview = container.querySelector<HTMLElement>("[data-card-preview]");
    expect(preview).not.toBeNull();
    expect(Number.parseFloat(preview!.style.left)).toBeCloseTo((820 - 354 * 0.85 - 2) / 2, 5);
    expect(faceBox(container).width).toBeCloseTo(354 * 0.85, 5);
  });

  it("keeps a hold clear of a side notch", () => {
    setViewport(844, 390);
    document.documentElement.style.setProperty("--safe-left", "400px");
    const object = cardIn("Exile");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} />);

    expect(Number.parseFloat(container.querySelector<HTMLElement>("[data-card-preview]")!.style.left)).toBe(400);
  });

  it.each([1366, 2160])("keeps a rotated hold inside both edges with the log docked at height %i", (height) => {
    setViewport(1024, height);
    previewArt.rotated = true;
    const object = cardIn("Exile");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);
    const row = document.createElement("div");
    row.dataset.playerHand = "";
    row.style.setProperty("--game-log-width", "320px");
    document.body.appendChild(row);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} />);

    const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
    const right = Number.parseFloat(preview.style.left) + faceBox(container).width + 2;
    expect(Number.parseFloat(preview.style.left)).toBeGreaterThanOrEqual(16);
    expect(right).toBeLessThanOrEqual(1024 - 320 - 16 + 0.5);
    row.remove();
  });

  it.each(["Hand", "Exile"] as const)("refits a held %s card when the log opens and closes without a resize", (zone) => {
    setViewport(1024, 2160);
    previewArt.rotated = true;
    const object = cardIn(zone);
    loadCard(object);
    useUiStore.getState().setLogPanelOpen(false);
    useUiStore.getState().beginTouchHold(object.id);
    const row = document.createElement("div");
    row.dataset.playerHand = "";
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = String(object.id);
    source.getBoundingClientRect = () => new DOMRect(450, 1900, 100, 140);
    row.appendChild(source);
    document.body.appendChild(row);
    try {
      const { container } = render(
        <CardPreview cardName={object.name} objectId={object.id} handSourceObjectId={zone === "Hand" ? object.id : undefined} />,
      );
      const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
      const original = faceBox(container).width;
      expect(original).toBeGreaterThan(704);
      const dock = (open: boolean) => {
        row.style.setProperty("--game-log-width", open ? "320px" : "0px");
        source.style.setProperty("--game-log-width", open ? "320px" : "0px");
        act(() => useUiStore.getState().setLogPanelOpen(open));
      };
      dock(true);
      const left = Number.parseFloat(preview.style.left);
      expect(left).toBeGreaterThanOrEqual(16);
      expect(left + faceBox(container).width + 2).toBeLessThanOrEqual(688);
      expect(useUiStore.getState().touchHoldObjectId).toBe(object.id);
      dock(false);
      expect(faceBox(container).width).toBeCloseTo(original, 4);
    } finally {
      row.remove();
      useUiStore.getState().setLogPanelOpen(false);
    }
  });

  it("centres the hold even when the preview-mode preference docks the mouse preview", () => {
    setViewport(1180, 820);
    const object = cardIn("Hand");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} handSourceObjectId={object.id} dockSide />);

    const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
    expect(preview.style.bottom).toBe("0px");
    expect(preview.style.right).toBe("");
    expect(preview.style.transformOrigin).toBe("50% 50%");
  });

  it.each([
    { name: "centred over the held card", left: 400, expected: 450 - (410 * 0.85 + 2) / 2 },
    { name: "kept left of the docked log", left: 800, expected: 1180 - 320 - (410 * 0.85 + 2) - 16 },
  ])("places a hand card's hold $name", ({ left, expected }) => {
    setViewport(1180, 820);
    const object = cardIn("Hand");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = String(object.id);
    source.style.setProperty("--game-log-width", "320px");
    Object.defineProperty(source, "offsetWidth", { configurable: true, value: 100 });
    source.getBoundingClientRect = () => ({
      bottom: 800, height: 140, left, right: left + 100, top: 660, width: 100, x: left, y: 660, toJSON: () => ({}),
    });
    document.body.appendChild(source);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} handSourceObjectId={object.id} />);

    const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
    expect(Number.parseFloat(preview.style.left)).toBeCloseTo(expected, 0);
    expect(preview.style.transformOrigin).toBe("50% 100%");
  });

  it("leaves the mouse hand hover bottom-anchored when the store names another card", () => {
    setViewport(390, 844);
    const object = cardIn("Hand");
    loadCard(object);
    useUiStore.getState().beginTouchHold(999);
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = String(object.id);
    Object.defineProperty(source, "offsetWidth", { configurable: true, value: 100 });
    source.matches = vi.fn((selector) => selector === ":hover");
    source.getBoundingClientRect = () => ({
      bottom: 800, height: 140, left: 200, right: 300, top: 660, width: 100, x: 200, y: 660, toJSON: () => ({}),
    });
    document.body.appendChild(source);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} handSourceObjectId={object.id} />);

    const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
    expect(preview.style.bottom).toBe("0px");
    expect(preview.style.left).not.toContain("calc(");
    expect(preview.style.top).toBe("");
  });

  it("leaves from the centred view it had, not as the hand hover, once the finger lifts", () => {
    setViewport(390, 844);
    const object = cardIn("Hand");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);

    useUiStore.setState({ inspectedObjectId: object.id });
    // Like GameCardPreview: the one store update that lifts the finger also takes the card away.
    function Host() {
      const id = useUiStore((s) => s.inspectedObjectId);
      return <CardPreview cardName={id == null ? null : "Pithing Needle"} objectId={id} handSourceObjectId={id} />;
    }
    const { container } = render(<Host />);
    const held = faceBox(container).width;

    act(() => useUiStore.getState().dismissPreview());

    const preview = container.querySelector<HTMLElement>("[data-card-preview]")!;
    expect(preview.style.bottom).toBe("0px");
    expect(faceBox(container).width).toBeCloseTo(held, 5);
  });

  it.each([
    { name: "a phone scrub, which grows from the card", touchActive: true, drawn: true },
    { name: "a tablet long press, which fades in", touchActive: false, drawn: true },
    { name: "a hand card whose own art never drew", touchActive: false, drawn: false },
  ])("borrows only drawn hand art while its image loads: $name", ({ touchActive, drawn }) => {
    setViewport(390, 844);
    previewArt.loading = true;
    const object = cardIn("Hand");
    loadCard(object);
    useUiStore.getState().beginTouchHold(object.id);
    const source = document.createElement("div");
    source.dataset.handCard = "";
    source.dataset.objectId = String(object.id);
    if (touchActive) source.dataset.handTouchActive = "true";
    source.innerHTML = '<div data-hand-card-face><img src="small-art.png"></div>';
    // jsdom loads no images: say whether this one drew.
    const art = source.querySelector("img")!;
    Object.defineProperty(art, "complete", { value: true });
    Object.defineProperty(art, "naturalWidth", { value: drawn ? 244 : 0 });
    document.body.appendChild(source);

    const { container } = render(<CardPreview cardName="Pithing Needle" objectId={object.id} handSourceObjectId={object.id} />);

    const borrowed = container.querySelector('[data-preview-face] img[src$="small-art.png"]');
    if (drawn) expect(borrowed).not.toBeNull();
    else expect(borrowed).toBeNull();
  });
});
