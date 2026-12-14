import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { UNPLAYABLE_ROSE_EDGE } from "../../../animation/unplayableCard.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore, type MobileHandGesture } from "../../../stores/uiStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { MobileHeldHandCard } from "../MobileHeldHandCard.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn(() => ({ src: null, isLoading: true, isRotated: false, isFlip: false })),
}));

afterEach(() => {
  cleanup();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

describe("MobileHeldHandCard", () => {
  const object = buildGameObject({ id: 11, zone: "Hand", name: "Lightning Bolt" });
  const gesture: MobileHandGesture = {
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
    offsetX: 12,
    offsetY: -90,
    playable: true,
    castReady: true,
  };

  it("portals a hand-sized gold card at the finger's direct displacement", () => {
    render(<MobileHeldHandCard gesture={gesture} object={object} />);

    const heldCard = document.querySelector<HTMLElement>("[data-mobile-held-card]");
    expect(heldCard).not.toBeNull();
    expect(heldCard).toHaveAttribute("data-mobile-held-card-state", "cast-ready");
    expect(heldCard).toHaveAttribute("data-mobile-held-card-motion", "velocity");
    expect(heldCard?.querySelector(".ring-amber-300")?.closest("[data-card-carry]")).not.toBeNull();
    expect(heldCard?.style.left).toBe("232px");
    expect(heldCard?.style.top).toBe("490px");
    expect(heldCard?.style.width).toBe("120px");
    expect(heldCard?.style.height).toBe("168px");
  });

  it("shows the rose edge instead of the offered glow when the engine refuses the play", () => {
    render(
      <MobileHeldHandCard
        gesture={{ ...gesture, phase: "return", castReady: false, refused: true, completeReturn: () => {} }}
        object={object}
      />,
    );
    const heldCard = document.querySelector("[data-mobile-held-card]");
    expect(heldCard).toHaveAttribute("data-mobile-held-card-state", "refused");
    const classes = Array.from(heldCard!.querySelectorAll("[class]"), (node) => node.classList);
    expect(classes.some((list) => list.contains(UNPLAYABLE_ROSE_EDGE))).toBe(true);
    expect(classes.some((list) => list.contains("ring-cyan-400"))).toBe(false);
    // The refused return fades the edge out over the glide; a held (not refused) card never does.
    const edge = heldCard!.querySelector<HTMLElement>(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`);
    expect(edge?.style.boxShadow).toContain("0 0 14px 3px");
  });

  it("drops below dialogs only while a released card glides home unrefused", () => {
    const returning = { ...gesture, phase: "return" as const, castReady: false, refused: false };
    const layer = () => document.querySelector<HTMLElement>("[data-mobile-held-card]")!.style.zIndex;
    const { rerender } = render(<MobileHeldHandCard gesture={gesture} object={object} />);
    expect(layer()).toBe("");
    rerender(<MobileHeldHandCard gesture={returning} object={object} />);
    expect(layer()).toBe(String(GAME_Z.handReturn));
  });

  it("holds no settlement claim for a held card that stops being drawn", () => {
    const claims = () => useUiStore.getState().cardCarrySettleOwners.size;
    for (const next of [null, { ...gesture, phase: "preview" as const }]) {
      const { rerender, unmount } = render(<MobileHeldHandCard gesture={gesture} object={object} />);
      rerender(<MobileHeldHandCard gesture={next} object={object} />);
      // A claim left behind suppresses the next card's inspection and keeps the board lifted.
      expect(claims()).toBe(0);
      unmount();
    }
  });

  it("keeps the rose edge whole, with no fade, while an unoffered card is merely held above the line", () => {
    render(<MobileHeldHandCard gesture={{ ...gesture, playable: false, castReady: false, offsetY: -200 }} object={object} />);
    const heldCard = document.querySelector("[data-mobile-held-card]");
    // A held card paints the class's whole edge: no Motion value overrides its shadow.
    const edge = heldCard?.querySelector<HTMLElement>(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`);
    expect(edge).not.toBeNull();
    expect(edge?.style.boxShadow).toBe("");
  });

  it("leaves no rose edge once the refused glide has ended and the gesture is cleared", () => {
    const returning = { ...gesture, phase: "return" as const, castReady: false };
    const { rerender } = render(<MobileHeldHandCard gesture={{ ...returning, refused: true }} object={object} />);
    expect(document.querySelector("[data-mobile-held-card]")).not.toBeNull();
    expect(document.body.querySelectorAll(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`)).toHaveLength(1);
    // The refusal ending clears the flag while the card is still held: the edge
    // goes with it, not only with the card's unmount.
    rerender(<MobileHeldHandCard gesture={{ ...returning, refused: false }} object={object} />);
    expect(document.querySelector("[data-mobile-held-card]")).not.toBeNull();
    expect(document.body.querySelectorAll(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`)).toHaveLength(0);
    rerender(<MobileHeldHandCard gesture={null} object={object} />);
    expect(document.querySelector("[data-mobile-held-card]")).toBeNull();
  });

  it("paints independently in the held portal and retires the proof on cancel", () => {
    const name = "Eternal Witness";
    const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
    const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
    const src = `https://cards.scryfall.io/normal/front/3/9/${printingId}.jpg?1783915632`;
    const printing = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } } as const;
    const card = { ...object, name, printing, printed_ref: { oracle_id: oracleId, face_name: name } };
    const mock = vi.mocked(useCardImage);
    mock.mockImplementation((_name, options) => ({
      src, isLoading: false, isRotated: false, isFlip: false,
      ownerFace: options?.ownerPrinting ? {
        printing: options.ownerPrinting, oracleId, printingId, faceIndex: 0, generation: printingId, source: { kind: "remote", src },
      } : undefined,
    }));
    try {
      const { container, rerender } = render(<MobileHeldHandCard gesture={gesture} object={card} />);
      const node = screen.getByAltText(name);
      expect(container).not.toContainElement(node);
      expect(node).toHaveAttribute("src", src);
      expect(document.querySelector("[data-card-foil]")).toBeNull();
      Object.defineProperties(node, {
        decode: { value: undefined }, currentSrc: { value: src }, complete: { value: true },
        naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
      });
      fireEvent.load(node);
      expect(node.nextElementSibling).toHaveAttribute("data-card-foil", "standard");
      rerender(<MobileHeldHandCard gesture={null} object={card} />);
      expect(node).not.toBeInTheDocument();
      expect(document.querySelector("[data-card-foil]")).toBeNull();
    } finally {
      mock.mockReset();
    }
  });

  it("does not render during the stationary large-preview phase", () => {
    render(
      <MobileHeldHandCard
        gesture={{ ...gesture, phase: "preview", castReady: false }}
        object={object}
      />,
    );

    expect(document.querySelector("[data-mobile-held-card]")).toBeNull();
  });

  it("disables velocity tilt when animations are disabled", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });

    render(<MobileHeldHandCard gesture={gesture} object={object} />);

    expect(document.querySelector("[data-mobile-held-card]")).not.toHaveAttribute(
      "data-mobile-held-card-motion",
    );
  });
});
