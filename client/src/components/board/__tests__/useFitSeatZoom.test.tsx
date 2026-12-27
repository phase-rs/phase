import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useRef, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { KeywordStrip } from "../KeywordStrip";
import { PermanentCard } from "../PermanentCard.tsx";
import { PlayerArea } from "../PlayerArea.tsx";
import { carryPictures, touchOrigin } from "../seatActivation.ts";
import { useFitSeatZoom } from "../useFitSeatZoom.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import type { InteractionId } from "../../../adapter/generated/interaction";
import { gameStateFactory, recommendedPassView } from "../../../test/factories/gameStateFactory.ts";
import { buildKeywordViews } from "../../../test/factories/keywordViews.ts";
import type { Keyword, Phase } from "../../../adapter/types.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
}));

/**
 * The fit's scheduling, on a stand-in seat. The test DOM lays nothing out, so each element reports the rectangle in its
 * `data-rect` ("x,y,width,height"), and a card placed past its row's right edge is a seat that does not fit.
 */
function Seat({ strayLand, enabled = true, mounted = true, surface = "0", children, landChildren }: {
  strayLand: boolean; enabled?: boolean; mounted?: boolean; surface?: string; children?: ReactNode; landChildren?: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useFitSeatZoom(ref, enabled, "1,2");
  // A seat with no game yet renders nothing under the hook.
  if (!mounted) return null;
  return (
    <div data-play-surface={surface} data-rect="0,0,200,200">
      <div ref={ref} data-testid="content">
        <div data-battlefield-row="creatures" data-rect="0,0,200,100">
          <div data-permanent-card="1" data-rect="0,0,50,50">
            {children ?? <button type="button">Grizzly Bears</button>}
          </div>
        </div>
        <div data-battlefield-row="lands" data-rect="0,100,200,100">
          <div data-permanent-card="2" data-rect={strayLand ? "180,100,50,50" : "0,100,50,50"}>{landChildren}</div>
        </div>
      </div>
    </div>
  );
}

/** The opponent's pane as the board mounts it: rows built from the store's state. */
function Pane({ splitOverview = true }: { splitOverview?: boolean } = {}) {
  const gameState = useGameStore((s) => s.gameState);
  return <PlayerArea playerId={1} mode="focused" splitOverview={splitOverview} battlefieldView={buildPlayerBattlefieldView(gameState, 1, false)} />;
}

/** The engine's turn and its tally of steps begun that turn (`steps_started_this_turn`). */
type Moment = { turn: number; steps: Partial<Record<Phase, number>> };

const pass = async (ms: number) => {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    const [x, y, width, height] = (this.getAttribute("data-rect") ?? "0,0,0,0").split(",").map(Number);
    return new DOMRect(x, y, width, height);
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("useFitSeatZoom", () => {
  it("takes a still seat without its active control glow", async () => {
    const { container, getByTestId } = render(<Seat strayLand />);
    await pass(5000);
    const live = getByTestId("content");
    expect(live.style.zoom).not.toBe("");
    const glow = document.createElement("span");
    glow.className = "control-reported-glow";
    live.querySelector("[data-permanent-card]")!.append(glow);
    container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    const picture = container.querySelector("[data-seat-hold]");
    expect(picture?.querySelector("[data-board-surface]")).toBeInTheDocument();
    expect(live).toHaveAttribute("data-seat-held");
    expect(picture?.querySelector(".control-reported-glow")).toBeNull();
    expect(glow).not.toBeInTheDocument();
  });

  it("keeps a lifted card's original hidden in the still seat", async () => {
    const { container } = render(<Seat strayLand />);
    await pass(5000);
    const original = container.querySelector("[data-permanent-card]")!;
    original.setAttribute("data-swing-original", "");
    container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    const copy = container.querySelector("[data-seat-hold] [data-swing-original]");
    expect(copy).not.toBeNull();
    expect(copy?.hasAttribute("data-permanent-card")).toBe(false);
  });

  it("keeps a held press when fitting is switched off and back on", async () => {
    const { getByTestId, rerender } = render(<Seat strayLand={false} enabled />);
    await pass(5000);
    const content = getByTestId("content");
    const button = content.querySelector("button")!;
    const seen: string[] = [];
    button.addEventListener("pointercancel", () => seen.push("pointercancel"));
    button.addEventListener("click", (event) => seen.push(`click:${event.defaultPrevented}`));
    button.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 41, bubbles: true, cancelable: true }));
    rerender(<Seat strayLand={false} enabled={false} />);
    rerender(<Seat strayLand={false} enabled />);
    button.dispatchEvent(new PointerEvent("pointerup", { pointerId: 41, bubbles: true, cancelable: true }));
    const click = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    button.dispatchEvent(click);
    expect(seen).toEqual(["click:false"]);
    expect(click.defaultPrevented).toBe(false);
  });

  it("still guards a held press after fitting is switched off and back on", async () => {
    const { getByTestId, rerender } = render(<Seat strayLand={false} enabled />);
    await pass(5000);
    const content = getByTestId("content");
    const button = content.querySelector("button")!;
    button.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 48, bubbles: true, cancelable: true }));
    rerender(<Seat strayLand={false} enabled={false} />);
    rerender(<Seat strayLand={false} enabled />);
    const clone = button.cloneNode(true) as HTMLButtonElement;
    button.replaceWith(clone);
    const clicked = vi.fn();
    clone.addEventListener("click", clicked);
    clone.dispatchEvent(new PointerEvent("pointerup", { pointerId: 48, bubbles: true, cancelable: true }));
    // The press is still guarded after the toggle, not merely forgotten.
    const click = clone.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
    expect(click).toBe(false);
    expect(clicked).not.toHaveBeenCalled();
    await pass(1100);
  });

  // As PlayerArea mounts it: fitting turns on in the commit that first renders the content.
  it("guards and fits content that mounts after the hook", async () => {
    const { getByTestId, rerender, unmount } = render(<Seat strayLand enabled={false} mounted={false} />);
    rerender(<Seat strayLand />);
    await pass(5000);
    const content = getByTestId("content");
    expect(content.style.zoom).not.toBe("");
    const button = content.querySelector("button")!;
    const cancelled = vi.fn();
    button.addEventListener("pointercancel", cancelled);
    button.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 47, bubbles: true, cancelable: true }));
    unmount();
    expect(cancelled).toHaveBeenCalledTimes(1);
    window.dispatchEvent(new PointerEvent("pointercancel", { pointerId: 47 }));
  });

  it("cancels a held press when the content unmounts with fitting off", () => {
    const { getByTestId, unmount } = render(<Seat strayLand={false} enabled={false} />);
    const button = getByTestId("content").querySelector("button")!;
    const cancelled = vi.fn();
    button.addEventListener("pointercancel", cancelled);
    button.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 42, bubbles: true, cancelable: true }));
    unmount();
    expect(cancelled).toHaveBeenCalledTimes(1);
    window.dispatchEvent(new PointerEvent("pointercancel", { pointerId: 42 }));
  });

  it.each([
    ["state revision", "accepted", true],
    ["new prompt", "rejected", false],
    ["replaced control", "rejected", false],
  ] as const)(
    "validates a guarded click when the update changes the %s: %s",
    async (change, _outcome, acceptedExpected) => {
      const state = gameStateFactory.withPlayers(0, 1).declareAttackers({ player: 1 }).build();
      const withPrompt = (identity: string, revision: number) => ({
        ...state,
        derived: { ...state.derived, waiting_for_identity: identity, state_revision: revision },
      });
      const original = useGameStore.getState();
      const viewer = { ...recommendedPassView("pass"), interactionIds: [], opportunities: [] };
      const initial = withPrompt("prompt", 1);
      useGameStore.setState({ gameState: initial, waitingFor: initial.waiting_for, viewerInteraction: viewer });
      try {
        const { getByTestId } = render(<Seat strayLand={false} />);
        await pass(5000);
        const content = getByTestId("content");
        const button = content.querySelector("button")!;
        const activated = vi.fn();
        button.addEventListener("click", activated);
        button.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 43, bubbles: true, cancelable: true }));
        let target = button;
        if (change === "replaced control") {
          const replacement = button.cloneNode(true) as HTMLButtonElement;
          button.replaceWith(replacement);
          target = replacement;
          target.addEventListener("click", activated);
        } else {
          const next = withPrompt(change === "new prompt" ? "other" : "prompt", change === "state revision" ? 2 : 1);
          act(() => {
            useGameStore.setState({ gameState: next });
          });
        }
        target.dispatchEvent(new PointerEvent("pointerup", { pointerId: 43, bubbles: true, cancelable: true }));
        const click = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
        const accepted = target.dispatchEvent(click);
        expect(activated).toHaveBeenCalledTimes(acceptedExpected ? 1 : 0);
        expect(accepted).toBe(acceptedExpected);
        await pass(1100);
      } finally {
        useGameStore.setState(original, true);
      }
    },
  );

  it("guards clicks on a seat whose fitting is off: valid accepted, stale rejected", async () => {
    const land = gameObjectFactory.land().named("Glade").onBattlefield().ownedBy(1).withId(7).build();
    const state = gameStateFactory.withPlayers(0, 1).withObjects(land).declareAttackers({ player: 1 }).build();
    const withIdentity = (identity: string) => ({
      ...state,
      derived: { ...state.derived, waiting_for_identity: identity },
    });
    const original = useGameStore.getState();
    const collapseLands = usePreferencesStore.getState().collapseLands;
    const initial = withIdentity("prompt");
    useGameStore.setState({ gameState: initial, waitingFor: initial.waiting_for, viewerInteraction: null });
    usePreferencesStore.setState({ collapseLands: "on" });
    try {
      const { container } = render(<Pane splitOverview={false} />);
      const button = container.querySelector<HTMLButtonElement>("[data-zone-summary] button")!;
      expect(button).not.toBeNull();
      const press = (pointerId: number) =>
        button.dispatchEvent(new PointerEvent("pointerdown", { pointerId, bubbles: true, cancelable: true }));
      const lift = (pointerId: number) =>
        button.dispatchEvent(new PointerEvent("pointerup", { pointerId, bubbles: true, cancelable: true }));
      const click = () => button.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
      act(() => {
        press(45);
        lift(45);
      });
      let accepted = false;
      act(() => {
        accepted = click();
      });
      expect(accepted).toBe(true);
      act(() => {
        press(46);
        lift(46);
        useGameStore.setState({ gameState: withIdentity("other") });
      });
      act(() => {
        accepted = click();
      });
      expect(accepted).toBe(false);
      await pass(1100);
    } finally {
      usePreferencesStore.setState({ collapseLands });
      useGameStore.setState(original, true);
    }
  });

  it("keeps the paint of a counted card and its markers without copying lookup attributes", async () => {
    function CountedCardSeat() {
      const ref = useRef<HTMLDivElement>(null);
      useFitSeatZoom(ref, true, "1,2");
      return (
        <div data-rect="0,0,200,200">
          <div ref={ref}>
            <div data-battlefield-row="creatures" data-rect="0,0,200,100">
              <PermanentCard objectId={1} countBadge={{ kind: "pile", value: 5 }} />
            </div>
            <div data-battlefield-row="lands" data-rect="0,100,200,100">
              <div data-permanent-card="2" data-rect="180,100,50,50" />
            </div>
          </div>
        </div>
      );
    }

    const { gameState: previousGameState } = useGameStore.getState();
    const { battlefieldCardDisplay, showKeywordStrip } = usePreferencesStore.getState();
    const keywords: Keyword[] = ["Flying", "FirstStrike", "Vigilance", "Trample"];
    const creature = gameObjectFactory.creature().named("Serra Angel").onBattlefield().ownedBy(1).withId(1).build();
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", showKeywordStrip: true });
    useGameStore.setState({ gameState: {
      ...gameStateFactory.withPlayers(0, 1).withObjects(creature).priority(0).build(),
      derived: {
        ...buildKeywordViews({ 1: keywords.map((keyword) => ({
          keyword, origin: keyword === "Flying" || keyword === "Vigilance"
            ? { kind: "printed" } : { kind: "granted", source_name: "Akroma's Memorial" },
        })) }),
        battlefield_statuses: { 1: [{ kind: "ring_bearer" }] },
      },
    } });
    const { container, unmount } = render(<CountedCardSeat />);
    try {
      await pass(5000);
      // Simulate the result of the live Ring-bearer fit measurement; this DOM has no text layout.
      container.querySelector(".permanent-status-ring")!.setAttribute("data-status-fit", "mark");
      container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);

      const copy = container.querySelector("[data-seat-hold]")!;
      const face = copy.querySelector(".permanent-count-slot > .permanent-card-face.permanent-card-counted")!;
      expect(face.querySelector(".permanent-pt-anchor")).not.toBeNull();
      const strip = face.querySelector(".counted-keyword-strip > .permanent-keyword-trigger")!;
      expect(strip.querySelector('[data-keyword-min-cells="3"]')).toHaveAttribute("aria-label", "First Strike");
      for (const cap of [1, 2, 3]) expect(strip.querySelector(`.permanent-keyword-overflow-${cap}`)).toHaveTextContent(`+${5 - cap}`);
      expect(face.querySelector('.permanent-status-lane[data-status-display="art_crop"] .permanent-status-ring[data-status-fit="mark"]')).toHaveTextContent("Ring-bearer");
      expect(face.nextElementSibling).toHaveClass("permanent-count-badge", "permanent-count-pile");
      expect(face.nextElementSibling).toHaveTextContent("×5");
      expect(copy.querySelector("[data-permanent-card], [data-permanent-count-anchor], [data-permanent-count], [data-permanent-pt], [data-keyword-badge], [data-keyword-overflow], [data-status-badge], [data-permanent-status]")).toBeNull();
    } finally {
      unmount();
      usePreferencesStore.setState({ battlefieldCardDisplay, showKeywordStrip });
      useGameStore.setState({ gameState: previousGameState });
    }
  });

  it("fits again when a card changes rows and the counts stay the same", async () => {
    const { container, getByTestId } = render(<Seat strayLand={false} />);
    await pass(5000);
    const content = getByTestId("content");
    expect(content.style.zoom).toBe("");
    // The land becomes a creature: it moves to the creature row, where it does not fit.
    const land = container.querySelector('[data-permanent-card="2"]')!;
    land.setAttribute("data-rect", "180,0,50,50");
    container.querySelector('[data-battlefield-row="creatures"]')!.appendChild(land);
    await pass(5000);
    expect(content.style.zoom).not.toBe("");
  });

  describe("with a folded creature row", () => {
    /**
     * A 200px seat with 150px of lands at full size; the folded row gets what they leave. Its front card fills the row up to 60px.
     * The row is as high as its last render made it (`drawn`), so at 60px the card sticks out of any smaller room until the row
     * renders again. `pushed`: the row keeps 30px, and what stands above it pushes it down by so much. `intoRow`: the lands reach
     * into the row by so much, less 40px. `overhang`: the card is so much taller than the room its row leaves it. `above`: so much of the seat
     * lies empty above the row. `landBelow`: the lands stand right below the front card. `fan`: so much room
     * for a fan is kept to the right of the card. The row stands 8px inside the seat, and the
     * card at the very edge of the seat. `aside`: the card is 10px inside, and what is fanned out beside it pushes it out by so much.
     */
    function FoldedSeat({ lands = 150, drawn = 60, pushed, intoRow, overhang, aside, above, landBelow, fan }: {
      lands?: number; drawn?: number; pushed?: number; intoRow?: number; overhang?: number; aside?: number; above?: number; landBelow?: boolean; fan?: number;
    }) {
      const ref = useRef<HTMLDivElement>(null);
      useFitSeatZoom(ref, true, "1,2");
      return (
        <div data-play-surface="1" data-seat="">
          <div ref={ref} data-testid="content" data-lands={lands} data-pushed={pushed} data-into-row={intoRow} data-overhang={overhang} data-aside={aside} data-above={above} data-land-below={landBelow}>
            <div data-room=""><div data-battlefield-row="creatures" data-pile-layout="beside" data-seat="" style={{ height: drawn }}><div data-permanent-card="1" data-front="" style={{ marginRight: fan }} /></div></div>
            <div data-battlefield-row="lands" data-seat=""><div data-permanent-card="2" data-land="" /></div>
          </div>
        </div>
      );
    }
    const roomAt = ({ dataset }: HTMLElement, zoom: number) => dataset.pushed
      ? { top: Number(dataset.pushed) * zoom, height: 30 }
      : { top: 0, height: Math.max(0, 200 - Number(dataset.lands) * zoom) };
    beforeEach(() => {
      vi.mocked(Element.prototype.getBoundingClientRect).mockImplementation(function (this: Element) {
        const content = document.querySelector<HTMLElement>('[data-testid="content"]')!;
        const zoom = Number(content.style.zoom || 1);
        const { top, height } = roomAt(content, zoom);
        if (this.hasAttribute("data-room")) return new DOMRect(0, top, 200, height);
        if (this.hasAttribute("data-front")) {
          const face = Math.min(60, parseFloat(this.parentElement!.style.height)) * zoom + Number(content.dataset.overhang ?? 0);
          return new DOMRect(10 - Number(content.dataset.aside ?? 10 / zoom) * zoom, top + (height - face) / 2, face * 0.7, face);
        }
        const into = Math.max(0, Number(content.dataset.intoRow ?? 0) * zoom - 40);
        const above = Number(content.dataset.above ?? 0);
        if (this === content.parentElement) return new DOMRect(0, -above, 200, 200 + above);
        if (this.hasAttribute("data-pile-layout")) return new DOMRect(8, top, 184, height);
        if (this.hasAttribute("data-land")) return new DOMRect(into || content.dataset.landBelow ? 0 : 100, content.dataset.pushed ? 0 : height - into, 40 * zoom, Number(content.dataset.lands) * zoom);
        return new DOMRect(0, 0, 200, 200);
      });
      vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) {
        const content = document.querySelector<HTMLElement>('[data-testid="content"]')!;
        const zoom = Number(content.style.zoom || 1);
        return this.hasAttribute("data-room") ? roomAt(content, zoom).height / zoom : 0;
      });
    });

    it("keeps full size when the row has room for its card, although the card on screen still sticks out", async () => {
      const { getByTestId } = render(<FoldedSeat lands={150} />);
      await pass(5000);
      // 50px of room, a 60px card from the last render.
      expect(getByTestId("content").style.zoom).toBe("");
    });

    it("takes the largest zoom that leaves the row its 24px, and the same one each time", async () => {
      const { getByTestId } = render(<FoldedSeat lands={190} />);
      const zooms: number[] = [];
      for (let round = 0; round < 4; round++) {
        await pass(5000);
        zooms.push(Number(getByTestId("content").style.zoom));
        getByTestId("content").querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", String(round));
      }
      // 200 - 190 * zoom >= 24 up to 0.926.
      for (const zoom of zooms) expect(zoom).toBeGreaterThan(0.91);
      for (const zoom of zooms) expect(zoom).toBeLessThan(0.927);
      expect(new Set(zooms).size).toBe(1);
    });

    it("shrinks until the front card is back inside the seat when the other rows push its row out", async () => {
      const { getByTestId } = render(<FoldedSeat pushed={190} />);
      await pass(5000);
      // The row lies 190 * zoom down, and its card is 30 * zoom high in the middle of its 30px: inside the seat up to 0.903.
      const zoom = Number(getByTestId("content").style.zoom);
      expect(zoom).toBeGreaterThan(0.89);
      expect(zoom).toBeLessThan(0.9045);
    });

    it("shrinks until a land no longer lies on the front card at the size it will have", async () => {
      // Drawn at 20px the card is clear of the land; at full size it will fill the 50px it has.
      const { getByTestId } = render(<FoldedSeat lands={150} drawn={20} intoRow={50} />);
      await pass(5000);
      // Up to 0.903 the card, 60 * zoom in the middle of its room, ends above the land.
      const zoom = Number(getByTestId("content").style.zoom);
      expect(zoom).toBeGreaterThan(0.89);
      expect(zoom).toBeLessThan(0.9065);
    });

    it("keeps full size when the card sticks out of its own row into empty space", async () => {
      const { getByTestId } = render(<FoldedSeat lands={150} overhang={20} above={20} />);
      await pass(5000);
      expect(getByTestId("content").style.zoom).toBe("");
    });

    it.each([
      ["crosses the edge of the seat", {}],
      ["lies on a card of the next row", { above: 20, landBelow: true }],
    ])("shrinks until the card no longer %s when it sticks out of its own row", async (_, board) => {
      const { getByTestId } = render(<FoldedSeat lands={150} overhang={20} {...board} />);
      await pass(5000);
      // 60 * zoom + 20 fits into 200 - 150 * zoom, a quarter pixel over at each end, up to 0.8595.
      const zoom = Number(getByTestId("content").style.zoom);
      expect(zoom).toBeGreaterThan(0.85);
      expect(zoom).toBeLessThan(0.861);
    });

    it("shrinks until the card is back inside the seat when a fan beside it pushes it out", async () => {
      const { getByTestId } = render(<FoldedSeat lands={150} aside={12} />);
      await pass(5000);
      // 10 - 12 * zoom >= -0.25 up to 0.854.
      const zoom = Number(getByTestId("content").style.zoom);
      expect(zoom).toBeGreaterThan(0.84);
      expect(zoom).toBeLessThan(0.855);
    });

    it("shrinks until the room for a fan beside the card is inside the seat", async () => {
      const { getByTestId } = render(<FoldedSeat lands={150} fan={170} />);
      await pass(5000);
      // The card fills its room, (200 - 150 * zoom) * zoom, and is 0.7 as wide; with the fan's 170 * zoom that is 200.5px at 0.957.
      const zoom = Number(getByTestId("content").style.zoom);
      expect(zoom).toBeGreaterThan(0.945);
      expect(zoom).toBeLessThan(0.958);
    });

    it("keeps no room for a card in a row that shows its button alone", async () => {
      const { getByTestId } = render(<FoldedSeat lands={190} />);
      const content = getByTestId("content");
      content.querySelector("[data-front]")!.remove();
      await pass(5000);
      content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(5000);
      expect(content.style.zoom).toBe("");
    });

    it("leaves the row at the height it was drawn with", async () => {
      const { getByTestId } = render(<FoldedSeat lands={190} />);
      await pass(5000);
      expect(getByTestId("content").querySelector<HTMLElement>("[data-pile-layout]")!.style.height).toBe("60px");
    });

    it("asks for the room again once the board has changed", async () => {
      const { getByTestId } = render(<FoldedSeat lands={520} />);
      await pass(5000);
      const content = getByTestId("content");
      expect(Number(content.style.zoom)).toBeLessThan(0.386);
      content.dataset.lands = "190";
      content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(5000);
      expect(Number(content.style.zoom)).toBeGreaterThan(0.91);
      expect(Number(content.style.zoom)).toBeLessThan(0.927);
    });

    describe("beside a regroup control on touch", () => {
      beforeEach(() => {
        vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(pointer: coarse)", media: query, addEventListener: () => {}, removeEventListener: () => {} }));
      });
      afterEach(() => vi.unstubAllGlobals());
      const fitted = async (lands: number, intoRow?: number) => {
        const { getByTestId } = render(<FoldedSeat lands={lands} intoRow={intoRow} />);
        const content = getByTestId("content");
        content.querySelector("[data-pile-layout]")!.setAttribute("data-regroup", "true");
        await pass(5000);
        return content;
      };

      it("takes the largest zoom that leaves the card its 24px, and its size back once the control goes", async () => {
        const content = await fitted(190);
        // 200 - 190 * zoom - 56 >= 24 up to 0.6315.
        expect(Number(content.style.zoom)).toBeGreaterThan(0.62);
        expect(Number(content.style.zoom)).toBeLessThan(0.632);
        content.querySelector("[data-pile-layout]")!.removeAttribute("data-regroup");
        await pass(5000);
        expect(Number(content.style.zoom)).toBeGreaterThan(0.91);
        expect(Number(content.style.zoom)).toBeLessThan(0.927);
      });

      it("fits the other rows when the control leaves the card no height at any zoom", async () => {
        // 200 - 460 * 0.35 leaves 39px, less than the control's 56px: the lands alone fit up to 200 / 460.
        const content = await fitted(460);
        expect(Number(content.style.zoom)).toBeGreaterThan(0.425);
        expect(Number(content.style.zoom)).toBeLessThan(0.4365);
      });

      it("judges the card at the size the control leaves it", async () => {
        // The card gets 44 of the row's 100px and ends at 72px; at the 60px it would have without the control, it would reach the land at 75px.
        const content = await fitted(100, 65);
        expect(content.style.zoom).toBe("");
      });
    });

    it("fits the other rows when even the smallest zoom leaves the folded row too little room", async () => {
      // 200 - 520 * 0.35 leaves 18px; the lands alone fit up to 200 / 520.
      const { getByTestId } = render(<FoldedSeat lands={520} />);
      await pass(5000);
      const zoom = Number(getByTestId("content").style.zoom);
      expect(zoom).toBeGreaterThan(0.375);
      expect(zoom).toBeLessThan(0.3855);
    });
  });

  it("ends the measurement on an activation key, which then reaches the control on screen", async () => {
    const { container, getByTestId } = render(<Seat strayLand />);
    await pass(5000);
    const content = getByTestId("content");
    expect(content.style.zoom).not.toBe("");
    const button = content.querySelector("button")!;
    const press = (key: string) => {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      button.dispatchEvent(event);
      return event.defaultPrevented;
    };
    // Opening a pile can give the seat room: it is measured again, 900ms later.
    container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    expect(content.hasAttribute("data-seat-held")).toBe(true);
    // The copy marks each card as a surface, for the hint that keeps clear of what is on screen.
    expect(container.querySelectorAll("[data-seat-hold] [data-board-surface]")).toHaveLength(2);
    const zoomed = content.style.zoom;
    expect(press("Enter")).toBe(false);
    expect(content.hasAttribute("data-seat-held")).toBe(false);
    expect(container.querySelector("[data-seat-hold]")).toBeNull();
    // Back at the size that was on screen; measured again later.
    expect(content.style.zoom).toBe(zoomed || content.style.zoom);
    expect(content.style.zoom).not.toBe("");
  });

  it("keeps the mark that limits a split summary's width on the picture, so the summary does not widen while it is up", async () => {
    const { container } = render(<Seat strayLand />);
    await pass(5000);
    const lands = container.querySelector('[data-battlefield-row="lands"]')!;
    lands.setAttribute("data-split-summary", "");
    lands.setAttribute("data-expanded-groups", "1");
    await pass(910);
    const hold = container.querySelector("[data-seat-hold]")!;
    expect(hold.querySelectorAll('[data-battlefield-row="lands"][data-split-summary]')).toHaveLength(1);
    // Anything no style reads is still left off.
    expect(hold.querySelector("[data-expanded-groups]")).toBeNull();
  });

  it("replays a press, release and click on the control on screen, and keeps focus off the picture", async () => {
    const { container, getByTestId } = render(<Seat strayLand />);
    await pass(5000);
    const content = getByTestId("content");
    const button = content.querySelector("button")!;
    const seen: string[] = [];
    for (const type of ["pointerdown", "pointerup", "click"]) button.addEventListener(type, (event) => seen.push(event.type));
    container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    const hold = container.querySelector<HTMLElement>("[data-seat-hold]")!;
    expect(hold.querySelector("button")!.getAttribute("tabindex")).toBe("-1");
    // The picture is over the button (and, as in the viewer's seat, its controls take pointers): a hit test answers the picture's
    // button unless the whole picture is out of the way.
    const picture = hold.querySelector("button")!;
    vi.spyOn(document, "elementFromPoint").mockImplementation(() => (hold.style.display === "none" ? button : picture));
    for (const type of ["pointerdown", "pointerup", "click"]) {
      hold.querySelector("button")!.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
    }
    // Nothing reaches the control before the rows have settled back.
    expect(seen).toEqual([]);
    await pass(60);
    expect(seen).toEqual(["pointerdown", "pointerup", "click"]);
    expect(container.querySelector("[data-seat-hold]")).toBeNull();
  });

  it.each([
    { target: "the same marker", selector: '[data-battlefield-row="creatures"] button', staysOpen: true },
    { target: "the same marker with the list opened after the copy", selector: '[data-battlefield-row="creatures"] button', staysOpen: true, openAfterCopy: true },
    { target: "another card's marker with the same name", selector: '[data-battlefield-row="lands"] button' },
    { target: "outside the marker", selector: '[data-battlefield-row="lands"]' },
    { target: "outside the marker with replay refused", selector: '[data-battlefield-row="lands"]', refused: true },
  ])("dismisses the pinned list at the right time for a still-copy press on $target", async ({ selector, staysOpen, refused, openAfterCopy }) => {
    const name = "Keywords of Feasting Hobbit";
    const marker = <KeywordStrip cardName="Feasting Hobbit" badgeSize="16px" keywords={[
      { keyword: { Devour: { n: 3, quality: { Subtype: "Food" } } }, origin: { kind: "printed" } },
    ]} />;
    const { container, getByTestId } = render(
      <Seat strayLand landChildren={marker}>{marker}</Seat>,
    );
    await pass(5000);
    const content = getByTestId("content");
    const trigger = content.querySelector("button")!;
    if (!openAfterCopy) fireEvent.click(trigger);
    content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    const hold = container.querySelector<HTMLElement>("[data-seat-hold]")!;
    if (openAfterCopy) fireEvent.click(trigger);
    const list = screen.getByRole("dialog", { name });
    expect(list).toBeVisible();

    const picture = hold.querySelector(selector)!;
    const live = refused ? trigger : content.querySelector(selector)!;
    vi.spyOn(document, "elementFromPoint").mockImplementation(() => (hold.style.display === "none" ? live : picture));
    const replayed = vi.fn();
    content.addEventListener("pointerdown", replayed, { capture: true });

    const pointer = { pointerId: 61, pointerType: "mouse", isPrimary: true, button: 0, clientX: 5, clientY: 5 };
    fireEvent.pointerDown(picture, pointer);
    if (staysOpen) expect(list).toBeVisible();
    else expect(list).not.toBeInTheDocument();
    fireEvent.pointerUp(picture, pointer);
    fireEvent.click(picture, { detail: 1, clientX: 5, clientY: 5 });
    await pass(60);

    expect(replayed).toHaveBeenCalledTimes(refused ? 0 : 1);
    expect(list).not.toBeInTheDocument();
    expect(container.querySelector("[data-seat-hold]")).toBeNull();
  });

  it.each([
    { initial: "closed", pointerType: "touch" },
    { initial: "mouse-hovered", pointerType: "touch" },
    { initial: "keyboard-focused", pointerType: "touch" },
    { initial: "pinned", pointerType: "touch" },
    { initial: "closed", pointerType: "pen" },
  ])(
    "preserves a $initial marker list when a still-copy $pointerType press is cancelled",
    async ({ initial, pointerType }) => {
      const { container } = render(
        <Seat strayLand>
          <KeywordStrip cardName="Serra Angel" badgeSize="16px" keywords={[
            { keyword: "Flying", origin: { kind: "printed" } },
          ]} />
        </Seat>,
      );
      await pass(5000);
      const live = screen.getByRole("button", { name: "Keywords of Serra Angel" });
      if (initial === "mouse-hovered") fireEvent.pointerEnter(live, { pointerType: "mouse" });
      if (initial === "keyboard-focused") act(() => live.focus());
      if (initial === "pinned") fireEvent.click(live);
      const expanded = initial === "closed" ? "false" : "true";
      expect(live).toHaveAttribute("aria-expanded", expanded);

      container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);
      const picture = container.querySelector("[data-seat-hold] button")!;
      vi.spyOn(document, "elementFromPoint").mockReturnValue(live);
      const cancelled = vi.fn();
      live.addEventListener("pointercancel", cancelled);
      const pointer = { pointerId: 62, pointerType, isPrimary: true, button: 0, clientX: 5, clientY: 5 };
      fireEvent.pointerDown(picture, pointer);
      await pass(60);
      expect(live).toHaveFocus();
      fireEvent.pointerCancel(picture, pointer);
      expect(cancelled).toHaveBeenCalledOnce();
      expect(live).toHaveAttribute("aria-expanded", expanded);
    },
  );

  it.each(["normal", "refused"] as const)(
    "gives an inner element of a replayed picture press one down and one end on a %s lift",
    async (outcome) => {
      const originalWaitingFor = useGameStore.getState().waitingFor;
      try {
        const { container, getByTestId } = render(<Seat strayLand />);
        await pass(5000);
        const content = getByTestId("content");
        const button = content.querySelector("button")!;
        const inner = document.createElement("span");
        button.append(inner);
        const seen: string[] = [];
        for (const type of ["pointerdown", "pointerup", "pointercancel"]) {
          inner.addEventListener(type, () => seen.push(type));
        }
        container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        await pass(910);
        const hold = container.querySelector<HTMLElement>("[data-seat-hold]")!;
        const pictureInner = hold.querySelector("button span")!;
        vi.spyOn(document, "elementFromPoint").mockImplementation(() => (hold.style.display === "none" ? inner : pictureInner));
        const pointer = (type: string) => new PointerEvent(type, {
          bubbles: true, cancelable: true, pointerId: 51, pointerType: "mouse", isPrimary: true, button: 0,
          buttons: 1, clientX: 5, clientY: 5,
        });
        pictureInner.dispatchEvent(pointer("pointerdown"));
        await pass(60);
        if (outcome === "refused") {
          useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
        }
        pictureInner.dispatchEvent(pointer("pointerup"));
        await pass(200);
        expect(seen).toEqual(outcome === "normal" ? ["pointerdown", "pointerup"] : ["pointerdown", "pointercancel"]);
      } finally {
        useGameStore.setState({ waitingFor: originalWaitingFor });
      }
    },
  );

  it.each(["seat", "object", "incarnation", "interaction", "control"] as const)(
    "drops the entire queued click if the %s changes before replay", async (change) => {
      const { container, getByTestId } = render(<Seat strayLand />);
      const original = useGameStore.getState().waitingFor;
      await pass(5000);
      const content = getByTestId("content");
      const card = content.querySelector<HTMLElement>('[data-permanent-card="1"]')!;
      const button = card.querySelector("button")!;
      const other = document.createElement("div");
      other.dataset.playSurface = "1";
      other.innerHTML = '<div data-permanent-card="3"><button type="button">Other seat</button></div>';
      container.append(other);
      const otherButton = other.querySelector("button")!;
      const seen = vi.fn();
      for (const live of [button, otherButton]) {
        for (const type of ["pointerdown", "pointerup", "click"]) live.addEventListener(type, seen);
      }
      content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);
      const picture = container.querySelector("[data-seat-hold] button")!;
      let hit = button;
      vi.spyOn(document, "elementFromPoint").mockImplementation(() => hit);
      for (const type of ["pointerdown", "pointerup", "click"]) {
        picture.dispatchEvent(new MouseEvent(type, { bubbles: true, clientX: 5, clientY: 5 }));
      }
      try {
        // Same screen coordinates, but no longer the pictured action.
        if (change === "seat") hit = otherButton;
        if (change === "object") card.dataset.permanentCard = "4";
        if (change === "incarnation") card.dataset.objectIncarnation = "2";
        if (change === "interaction") useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
        if (change === "control") {
          card.append(otherButton);
          hit = otherButton;
        }
        await pass(60);
        expect(seen).not.toHaveBeenCalled();
        expect(document.activeElement).not.toBe(otherButton);
        expect(container.querySelector("[data-seat-hold]")).toBeNull();
      } finally {
        useGameStore.setState({ waitingFor: original });
      }
    },
  );

  describe("when the row under the picture is built anew while a press waits", () => {
    const TYPES = ["pointerdown", "pointerup", "pointercancel", "click"];

    /** The picture of a seat whose Grizzly Bears says which stay on the battlefield it is, as real cards do. */
    async function pictured(prepare: (card: HTMLElement) => void = () => {}) {
      const { container, getByTestId } = render(<Seat strayLand />);
      await pass(5000);
      const content = getByTestId("content");
      const card = content.querySelector<HTMLElement>('[data-permanent-card="1"]')!;
      card.dataset.objectIncarnation = "1";
      prepare(card);
      content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);
      const hold = container.querySelector<HTMLElement>("[data-seat-hold]")!;
      const picture = [...hold.querySelectorAll("button")].at(-1)!;
      const seen: string[] = [];
      let hit: Element | null = null;
      vi.spyOn(document, "elementFromPoint").mockImplementation(() => hit);
      for (const type of TYPES) content.addEventListener(type, ({ target }) => seen.push(`${type}:${target === hit}`));
      const send = (type: string, target: EventTarget = picture, clientX = 5, pointerId = 71) => target.dispatchEvent(new PointerEvent(type, {
        pointerId, pointerType: "touch", isPrimary: true, bubbles: true, cancelable: true, clientX, clientY: 5,
      }));
      return { content, card, hold, seen, send, putUnderFinger: (element: Element | null) => { hit = element; } };
    }
    const rebuild = (card: HTMLElement) => {
      const again = card.cloneNode(true) as HTMLElement;
      card.replaceWith(again);
      return again;
    };
    const button = (card: HTMLElement) => card.querySelector("button");

    it("gives the whole click to the same button of the same card", async () => {
      const { card, hold, seen, send, putUnderFinger } = await pictured();
      for (const type of ["pointerdown", "pointerup", "click"]) send(type);
      putUnderFinger(button(rebuild(card)));
      await pass(70);
      expect(seen).toEqual(["pointerdown:true", "pointerup:true", "click:true"]);
      expect(hold.isConnected).toBe(false);
    });

    it.each([
      ["lifts on the picture", "pointerup", "picture", "pointerup:true"],
      ["is cancelled on the picture", "pointercancel", "picture", "pointercancel:true"],
      ["lifts outside the seat", "pointerup", "document", "pointercancel:true"],
      ["is cancelled outside the seat", "pointercancel", "document", "pointercancel:true"],
    ] as const)("ends the press once on that button when the finger %s", async (_, type, place, end) => {
      const { card, hold, seen, send, putUnderFinger } = await pictured();
      send("pointerdown");
      putUnderFinger(button(rebuild(card)));
      if (place === "picture") send(type);
      else send(type, document.documentElement);
      await pass(1100);
      expect(seen).toEqual(["pointerdown:true", end]);
      expect(hold.isConnected).toBe(false);
    });

    const again = (change: (card: HTMLElement) => void) => (card: HTMLElement) => {
      const next = rebuild(card);
      change(next);
      return button(next);
    };
    it.each<[string, (card: HTMLElement) => Element | null, ((card: HTMLElement) => void)?]>([
      ["another card", again((card) => { card.dataset.permanentCard = "4"; })],
      ["the card after it left and came back", again((card) => { card.dataset.objectIncarnation = "2"; })],
      ["the card in another group", again((card) => { card.dataset.groupedIds = "1 5"; card.dataset.groupedOccurrences = "1:1 5:1"; })],
      ["another button of the card", again((card) => { button(card)!.textContent = "Expand"; })],
      ["the card itself", rebuild],
      ["one of two such cards", again((card) => { card.after(card.cloneNode(true)); })],
      ["a button whose old one had changed its name before it left", (card) => {
        button(card)!.textContent = "Expand";
        return button(rebuild(card));
      }],
      ["one of two buttons that looked the same in the picture", again((card) => { card.querySelectorAll("button")[1].remove(); }),
        (card) => { card.append(button(card)!.cloneNode(true)); }],
      ["a card that does not say which stay it is", (card) => button(rebuild(card)), (card) => { delete card.dataset.objectIncarnation; }],
      ["a pile that does not say which stays its cards are", (card) => button(rebuild(card)), (card) => { card.dataset.groupedIds = "1 5"; }],
      ["nothing", (card) => { card.remove(); return null; }],
    ])("drops the press when %s is under the finger", async (_, change, prepare) => {
      const { card, hold, seen, send, putUnderFinger } = await pictured(prepare);
      for (const type of ["pointerdown", "pointerup", "click"]) send(type);
      putUnderFinger(change(card));
      await pass(1100);
      expect(seen).toEqual([]);
      expect(hold.isConnected).toBe(false);
    });

    // The player's own touch of another card can carry the picture on to the decision it opens (carryPictures).
    it.each([
      ["gives the press to a button that stayed", false, ["pointerdown:true", "pointerup:true", "click:true"]],
      ["drops the press for a button that was built anew", true, []],
    ] as const)("%s when an own touch has carried the picture to another decision", async (_, isRebuilt, expected) => {
      const { gameState, waitingFor } = useGameStore.getState();
      const onDecision = (identity: string, revision: number, ownTouch?: { from_revision: number; target: { object_id: number; incarnation: number } }) => {
        const state = gameStateFactory.build({ waiting_for: { type: "Priority", data: { player: 0 } } });
        useGameStore.setState({
          waitingFor: state.waiting_for,
          gameState: { ...state, derived: { ...state.derived, waiting_for_identity: identity, state_revision: revision, own_touch: ownTouch } } as typeof state,
        });
      };
      const touched = { object_id: 9, incarnation: 1 };
      try {
        onDecision("before", 1);
        const { card, seen, send, putUnderFinger } = await pictured();
        for (const type of ["pointerdown", "pointerup", "click"]) send(type);
        putUnderFinger(button(isRebuilt ? rebuild(card) : card));
        const origin = touchOrigin();
        onDecision("after", 2, { from_revision: 1, target: touched });
        carryPictures(touched, origin);
        await pass(1100);
        expect(seen).toEqual(expected);
      } finally {
        useGameStore.setState({ gameState, waitingFor });
      }
    });

    it("gives only the press made on the new decision to the rebuilt button when an older one still waits for it", async () => {
      const { gameState, waitingFor } = useGameStore.getState();
      const touched = { object_id: 9, incarnation: 1 };
      const onDecision = (identity: string, revision: number, isOwnTouch = false) => {
        const state = gameStateFactory.build({ waiting_for: { type: "Priority", data: { player: 0 } } });
        useGameStore.setState({
          waitingFor: state.waiting_for,
          gameState: {
            ...state, derived: {
              ...state.derived, waiting_for_identity: identity, state_revision: revision,
              own_touch: isOwnTouch ? { from_revision: revision - 1, target: touched } : undefined,
            },
          } as typeof state,
        });
      };
      try {
        onDecision("before", 1);
        const { content, card, hold, seen, send, putUnderFinger } = await pictured();
        const presses: number[] = [];
        content.addEventListener("pointerdown", (event) => presses.push(event.clientX));
        const click = (clientX: number) => {
          for (const type of ["pointerdown", "pointerup", "click"]) send(type, undefined, clientX);
        };
        click(5);
        putUnderFinger(button(rebuild(card)));
        // The player's own touch of Vile Bile opens the next decision, and the picture goes on to it.
        const origin = touchOrigin();
        onDecision("after", 2, true);
        carryPictures(touched, origin);
        click(6);
        await pass(1100);
        expect(presses).toEqual([6]);
        expect(seen).toEqual(["pointerdown:true", "pointerup:true", "click:true"]);
        expect(hold.isConnected).toBe(false);
      } finally {
        useGameStore.setState({ gameState, waitingFor });
      }
    });

    describe("while the cards still move", () => {
      /** A press waiting for a land that never stands still, and an empty spot and another seat's button beside the seat. */
      async function waiting() {
        const scene = await pictured();
        scene.putUnderFinger(button(scene.card));
        const land = scene.content.querySelector('[data-permanent-card="2"]')!;
        let x = 0;
        const move = async (ms: number) => {
          for (let passed = 0; passed < ms; passed += 10) {
            land.setAttribute("data-rect", `${x++},100,50,50`);
            await pass(10);
          }
        };
        const outside = render(<Seat strayLand={false} surface="1" />).container.querySelector("button")!;
        const heard: string[] = [];
        for (const type of ["pointerdown", "pointerup", "pointercancel", "click"]) outside.addEventListener(type, () => heard.push(type));
        return { ...scene, move, outside, heard };
      }
      const CLICK = ["pointerdown:true", "pointerup:true", "click:true"];

      it.each(["an empty spot", "another seat's button"])("delivers a finished click once when the same pointer then presses %s", async (place) => {
        const { seen, heard, send, move, outside } = await waiting();
        for (const type of ["pointerdown", "pointerup", "click"]) send(type);
        await move(150);
        expect(seen).toEqual([]);
        const second = place === "an empty spot" ? document.body : outside;
        send("pointerdown", second);
        expect(seen, "delivered before the new press takes the pointer").toEqual(CLICK);
        await move(200);
        for (const type of ["pointerup", "click"]) send(type, second);
        await move(1000);
        expect(seen).toEqual(CLICK);
        expect(heard).toEqual(place === "an empty spot" ? [] : ["pointerdown", "pointerup", "click"]);
      });

      it.each([
        ["another pointer, and gives it once the card is back", 73, CLICK],
        ["the same pointer, which calls it off", 71, []],
      ])("does not give a finished click to a card that is not back yet when the seat is left for a press of %s", async (_, id, expected) => {
        const { card, seen, heard, send, move, outside, putUnderFinger, content } = await waiting();
        for (const type of ["pointerdown", "pointerup", "click"]) send(type);
        const row = card.parentElement!;
        const again = card.cloneNode(true) as HTMLElement;
        card.remove();
        putUnderFinger(row);
        await move(150);
        for (const type of ["pointerdown", "pointerup", "click"]) send(type, outside, 5, id);
        expect(seen).toEqual([]);
        expect(heard).toEqual(["pointerdown", "pointerup", "click"]);
        row.append(again);
        putUnderFinger(button(again));
        await move(100);
        expect(content.contains(again)).toBe(true);
        await pass(500);
        expect(seen).toEqual(expected);
        expect(heard).toEqual(["pointerdown", "pointerup", "click"]);
      });

      it("calls off a press without its click when the same pointer presses elsewhere", async () => {
        const { seen, heard, send, move, outside } = await waiting();
        send("pointerdown");
        await move(150);
        send("pointerdown", outside);
        await move(1000);
        expect(seen).toEqual([]);
        expect(heard).toEqual(["pointerdown"]);
      });

      it.each(["presses elsewhere", "a key"])("delivers two pointers' finished clicks in the order they were made, before %s", async (what) => {
        const { content, card, hold, send, move, outside } = await waiting();
        const land = content.querySelector('[data-permanent-card="2"]')!;
        const pictures: Record<number, Element> = { 71: hold.querySelector("button")!, 72: hold.querySelector('[data-battlefield-row="lands"] > *')! };
        vi.spyOn(document, "elementFromPoint").mockImplementation((x) => (x < 50 ? button(card) : land));
        const order: string[] = [];
        for (const type of ["pointerdown", "pointerup", "click"]) {
          content.addEventListener(type, (event) => order.push(`${type}:${(event as PointerEvent).pointerId}`));
        }
        const made = ["pointerdown:71", "pointerdown:72", "pointerup:72", "click:72", "pointerup:71", "click:71"];
        for (const entry of made) {
          const [type, id] = entry.split(":");
          send(type, pictures[Number(id)], id === "71" ? 5 : 60, Number(id));
        }
        await move(150);
        expect(order).toEqual([]);
        // A third pointer, or a shortcut that belongs to no seat.
        if (what === "a key") document.body.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true }));
        else send("pointerdown", outside, 5, 73);
        expect(order).toEqual(made);
        await move(1000);
        expect(order).toEqual(made);
      });

      it("keeps a context menu waiting for its lift when a key is pressed", async () => {
        const { content, send, move } = await waiting();
        const order: string[] = [];
        for (const type of ["pointerdown", "contextmenu", "pointerup"]) content.addEventListener(type, () => order.push(type));
        for (const type of ["pointerdown", "contextmenu"]) send(type);
        await move(150);
        document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "x", bubbles: true, cancelable: true }));
        expect(order).toEqual([]);
        send("pointerup");
        await move(1000);
        expect(order).toEqual(["pointerdown", "contextmenu", "pointerup"]);
      });

      describe("in two seats", () => {
        /** Two seats whose pictures came up in order, 0 then 1, and whose lands move until told otherwise. */
        async function twoSeatsWaiting() {
          const { container } = render(<><Seat strayLand surface="0" /><Seat strayLand surface="1" /><button type="button">Elsewhere</button></>);
          await pass(5000);
          const seats = [...container.querySelectorAll<HTMLElement>("[data-play-surface]")];
          const lands = seats.map((seat) => seat.querySelector<HTMLElement>('[data-permanent-card="2"]')!);
          for (const land of lands) land.parentElement!.setAttribute("data-expanded-groups", "1");
          await pass(910);
          const buttons = seats.map((seat) => seat.querySelector<HTMLElement>('[data-testid="content"] button')!);
          const pictures = seats.map((seat) => seat.querySelector<HTMLElement>("[data-seat-hold] button")!);
          const under: Element[] = [...buttons];
          vi.spyOn(document, "elementFromPoint").mockImplementation((x) => under[x < 50 ? 0 : 1]);
          const order: string[] = [];
          const elsewhere = container.querySelector<HTMLElement>(":scope > button")!;
          for (const type of ["pointerdown", "pointerup", "click"]) {
            buttons.forEach((live, seat) => live.addEventListener(type, () => order.push(`${type}:${seat}`)));
          }
          elsewhere.addEventListener("pointerdown", () => order.push("elsewhere"));
          container.addEventListener("keydown", () => order.push("key"));
          const moving = new Set([0, 1]);
          let x = 0;
          let now = 0;
          const until = async (at: number) => {
            for (; now < at; now += 5) {
              x += 1;
              for (const seat of moving) lands[seat].setAttribute("data-rect", `${x},100,50,50`);
              await pass(5);
            }
          };
          const send = (type: string, target: Element, clientX: number, pointerId: number, pointerType: string) => target.dispatchEvent(new PointerEvent(type, {
            pointerId, pointerType, isPrimary: true, bubbles: true, cancelable: true, clientX, clientY: 5,
          }));
          const on = (seat: number, type: string) => send(type, pictures[seat], seat ? 60 : 5, 74 + seat, seat ? "touch" : "mouse");
          const click = (seat: number) => { for (const type of ["pointerdown", "pointerup", "click"]) on(seat, type); };
          /** What ends the wait of both seats at once. */
          const end = (how: string) => {
            if (how === "elsewhere") send("pointerdown", elsewhere, 200, 90, "touch");
            else elsewhere.dispatchEvent(new KeyboardEvent("keydown", { key: how, bubbles: true, cancelable: true }));
          };
          return { order, until, on, click, end, moving, buttons, under };
        }
        const clickOf = (seat: number) => [`pointerdown:${seat}`, `pointerup:${seat}`, `click:${seat}`];

        it.each([
          ["Tab", [0, 1]], ["Tab", [1, 0]], [" ", [0, 1]], [" ", [1, 0]], ["elsewhere", [0, 1]], ["elsewhere", [1, 0]],
        ] as const)("sends both clicks once, in the order they were made, before %j: seats %j", async (how, clicked) => {
          const { order, until, click, end } = await twoSeatsWaiting();
          click(clicked[0]);
          // Within the first 50 ms, or this press would itself send the first click out.
          await until(40);
          click(clicked[1]);
          await until(300);
          expect(order).toEqual([]);
          end(how);
          const expected = [...clickOf(clicked[0]), ...clickOf(clicked[1]), how === "elsewhere" ? "elsewhere" : "key"];
          expect(order).toEqual(expected);
          await until(1000);
          expect(order).toEqual(expected);
        });

        it("keeps the order of two overlapping clicks when the later picture was touched first", async () => {
          const { order, until, on, end } = await twoSeatsWaiting();
          on(1, "pointerdown");
          await until(75);
          on(0, "pointerdown");
          await until(120);
          for (const type of ["pointerup", "click"]) on(1, type);
          await until(165);
          for (const type of ["pointerup", "click"]) on(0, type);
          await until(300);
          expect(order).toEqual([]);
          end("Tab");
          expect(order).toEqual(["pointerdown:1", "pointerdown:0", "pointerup:1", "click:1", "pointerup:0", "click:0", "key"]);
          await until(1000);
          expect(order).toHaveLength(7);
        });

        it.each([[[0, 1]], [[1, 0]]])("sends the older click first when the seat of the newer one stands still sooner: seats %j", async ([older, newer]) => {
          const { order, until, click, moving } = await twoSeatsWaiting();
          click(older);
          await until(40);
          click(newer);
          moving.delete(newer);
          await until(200);
          expect(order).toEqual([...clickOf(older), ...clickOf(newer)]);
          await until(1000);
          expect(order).toHaveLength(6);
        });

        it.each([[[0, 1]], [[1, 0]]])("puts the other seat's click in its place when neither stands still within 400 ms: seats %j", async ([first, second]) => {
          const { order, until, click } = await twoSeatsWaiting();
          // The first seat's 400 ms run out sooner, and it holds a click older and one newer than the second seat's.
          click(first);
          await until(20);
          click(second);
          await until(40);
          click(first);
          await until(390);
          expect(order).toEqual([]);
          await until(405);
          expect(order).toEqual([...clickOf(first), ...clickOf(second), ...clickOf(first)]);
          await until(1000);
          expect(order).toHaveLength(9);
        });

        it("does not hold a click back for an older one whose card is not back, and sends that one once it is", async () => {
          const { order, until, click, moving, under, buttons } = await twoSeatsWaiting();
          under[1] = document.body;
          click(1);
          await until(40);
          click(0);
          moving.delete(0);
          await until(200);
          expect(order).toEqual(clickOf(0));
          under[1] = buttons[1];
          moving.delete(1);
          await until(600);
          expect(order).toEqual([...clickOf(0), ...clickOf(1)]);
        });

        it("does not split a click that began first but ended after the one that goes out", async () => {
          const { order, until, on, click, moving } = await twoSeatsWaiting();
          on(1, "pointerdown");
          await until(20);
          click(0);
          moving.delete(0);
          await until(45);
          for (const type of ["pointerup", "click"]) on(1, type);
          await until(200);
          expect(order).toEqual(clickOf(0));
          moving.delete(1);
          await until(600);
          expect(order).toEqual([...clickOf(0), ...clickOf(1)]);
        });

        it("does not split a click of another seat when the mouse moves on over the picture after its own click", async () => {
          const { order, until, on, moving } = await twoSeatsWaiting();
          on(0, "pointerdown");
          on(1, "pointerdown");
          for (const type of ["pointerup", "click"]) on(0, type);
          for (const type of ["pointerup", "click"]) on(1, type);
          on(0, "pointermove");
          // Both have waited their 50 ms by now.
          await until(110);
          expect(order).toEqual([]);
          moving.delete(0);
          await until(200);
          expect(order).toEqual(clickOf(0));
          moving.delete(1);
          await until(600);
          expect(order).toEqual([...clickOf(0), ...clickOf(1)]);
        });

        it("does not send a newer click early when the seat of the older one stands still", async () => {
          const { order, until, click, moving } = await twoSeatsWaiting();
          click(1);
          await until(40);
          click(0);
          // Both have waited their 50 ms by now.
          await until(110);
          expect(order).toEqual([]);
          moving.delete(1);
          await until(200);
          expect(order).toEqual(clickOf(1));
          moving.delete(0);
          await until(600);
          expect(order).toEqual([...clickOf(1), ...clickOf(0)]);
        });

        it.each([0, 1])("keeps a finished click waiting when the same seat is pressed again and the other has none: seat %j", async (seat) => {
          const { order, until, on, click, moving } = await twoSeatsWaiting();
          click(seat);
          await until(110);
          on(seat, "pointerdown");
          expect(order).toEqual([]);
          for (const type of ["pointerup", "click"]) on(seat, type);
          moving.delete(seat);
          await until(600);
          expect(order).toEqual([...clickOf(seat), ...clickOf(seat)]);
        });

        it.each([[[0, 1]], [[1, 0]]])("sends both seats' finished clicks in order when one of them is pressed again: seats %j", async ([older, newer]) => {
          const { order, until, on, click } = await twoSeatsWaiting();
          click(older);
          await until(20);
          click(newer);
          await until(110);
          on(older, "pointerdown");
          expect(order).toEqual([...clickOf(older), ...clickOf(newer)]);
        });

        it("comes to an end when every click makes another one", async () => {
          const { order, until, click, end, buttons, moving } = await twoSeatsWaiting();
          let isMaking = true;
          // Capped, so that a loop without an end fails here instead of hanging.
          let left = 20;
          buttons[1].addEventListener("click", () => { if (isMaking && left-- > 0) click(1); });
          click(1);
          await until(110);
          end("x");
          isMaking = false;
          // Each seat hears the key once, and sends what waited by then.
          expect(order).toEqual([...clickOf(1), ...clickOf(1), "key"]);
          moving.clear();
          await until(600);
          expect(order).toEqual([...clickOf(1), ...clickOf(1), "key", ...clickOf(1)]);
        });
      });

      it("delivers a finished click once when a key ends the wait", async () => {
        const { seen, send, move, hold } = await waiting();
        for (const type of ["pointerdown", "pointerup", "click"]) send(type);
        await move(150);
        document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
        expect(seen).toEqual(CLICK);
        expect(hold.isConnected).toBe(false);
        await move(1000);
        expect(seen).toEqual(CLICK);
      });
    });

    it("delivers the lift of a press whose context menu came before it", async () => {
      const { card, content, hold, send, putUnderFinger } = await pictured();
      putUnderFinger(button(card));
      const order: string[] = [];
      for (const type of ["pointerdown", "contextmenu", "pointerup"]) content.addEventListener(type, () => order.push(type));
      for (const type of ["pointerdown", "contextmenu", "pointerup"]) send(type);
      await pass(500);
      expect(order).toEqual(["pointerdown", "contextmenu", "pointerup"]);
      expect(hold.isConnected).toBe(false);
    });

    it("keeps a right press that waits with its menu and its lift when the same mouse presses the picture again", async () => {
      const { card, content, send, putUnderFinger } = await pictured();
      putUnderFinger(button(card));
      const order: string[] = [];
      for (const type of ["pointerdown", "contextmenu", "pointerup", "click"]) content.addEventListener(type, () => order.push(type));
      const made = ["pointerdown", "contextmenu", "pointerup", "pointerdown", "pointerup", "click"];
      for (const type of made) send(type);
      await pass(500);
      expect(order).toEqual(made);
    });

    it("starts the count over when a card moves between the last frame and the 50 ms", async () => {
      const { content, card, seen, send, putUnderFinger } = await pictured();
      putUnderFinger(button(card));
      for (const type of ["pointerdown", "pointerup", "click"]) send(type);
      await pass(49);
      content.querySelector('[data-permanent-card="2"]')!.setAttribute("data-rect", "7,100,50,50");
      await pass(11);
      expect(seen).toEqual([]);
      await pass(40);
      expect(seen).toEqual(["pointerdown:true", "pointerup:true", "click:true"]);
    });

    it("counts only frames as still: one at 50 ms is not enough, the next one is", async () => {
      const { card, seen, send, putUnderFinger } = await pictured();
      putUnderFinger(button(card));
      // Thirty frames a second.
      const frames: FrameRequestCallback[] = [];
      vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => frames.push(callback));
      vi.stubGlobal("cancelAnimationFrame", (id: number) => { delete frames[id - 1]; });
      const frame = () => { for (const callback of frames.splice(0)) callback?.(performance.now()); };
      try {
        for (const type of ["pointerdown", "pointerup", "click"]) send(type);
        await pass(33);
        frame();
        await pass(27);
        expect(seen).toEqual([]);
        await pass(6);
        frame();
        expect(seen).toEqual(["pointerdown:true", "pointerup:true", "click:true"]);
        await pass(500);
        expect(seen).toHaveLength(3);
      } finally {
        vi.unstubAllGlobals();
      }
    });

    it("waits while the cards still move, and goes on once they stand still", async () => {
      const { content, card, seen, send, putUnderFinger } = await pictured();
      putUnderFinger(button(card));
      for (const type of ["pointerdown", "pointerup", "click"]) send(type);
      const land = content.querySelector('[data-permanent-card="2"]')!;
      for (let x = 1; x <= 12; x++) {
        land.setAttribute("data-rect", `${x},100,50,50`);
        await pass(16);
      }
      expect(seen).toEqual([]);
      await pass(60);
      expect(seen).toEqual(["pointerdown:true", "pointerup:true", "click:true"]);
    });

    it("goes on after 400 ms when the cards never stand still", async () => {
      const { content, card, seen, send, putUnderFinger } = await pictured();
      putUnderFinger(button(card));
      for (const type of ["pointerdown", "pointerup", "click"]) send(type);
      const land = content.querySelector('[data-permanent-card="2"]')!;
      let x = 0;
      const move = async (ms: number) => {
        for (let passed = 0; passed < ms; passed += 10) {
          land.setAttribute("data-rect", `${x++},100,50,50`);
          await pass(10);
        }
      };
      await move(390);
      expect(seen).toEqual([]);
      await move(10);
      expect(seen).toEqual(["pointerdown:true", "pointerup:true", "click:true"]);
    });
  });

  it("ends the measurement when Tab is pressed from outside the seat, and when a press captured by the live control is released", async () => {
    const { container } = render(<Seat strayLand />);
    await pass(5000);
    const hold = () => container.querySelector("[data-seat-hold]");
    const open = async () => {
      container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", String(Math.random()));
      await pass(910);
      expect(hold()).not.toBeNull();
    };
    await open();
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
    expect(hold()).toBeNull();
    await pass(5000);
    await open();
    // The copy lets input through wherever the seat's own box would not take it.
    expect((hold() as HTMLElement).style.pointerEvents).toBe("none");
    vi.spyOn(document, "elementFromPoint").mockReturnValue(container.querySelector("button"));
    hold()!.querySelector("button")!.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, cancelable: true }));
    await pass(60);
    // The live control holds the pointer, so the release never reaches the copy.
    window.dispatchEvent(new MouseEvent("pointerup"));
    await pass(110);
    expect(hold()).toBeNull();
  });

  it("lets go of the picture when the gesture is cancelled where nothing is hit", async () => {
    const { container, getByTestId } = render(<Seat strayLand />);
    await pass(5000);
    container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    const hold = container.querySelector<HTMLElement>("[data-seat-hold]")!;
    // The press reaches the real button; the cancel lands where nothing is hit, and is still owed to the button.
    const live = getByTestId("content").querySelector("button")!;
    const seen: string[] = [];
    for (const type of ["pointerdown", "pointercancel"]) live.addEventListener(type, (event) => seen.push(event.type));
    vi.spyOn(document, "elementFromPoint").mockReturnValueOnce(live).mockReturnValue(null);
    const button = hold.querySelector("button")!;
    button.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, cancelable: true }));
    button.dispatchEvent(new MouseEvent("pointercancel", { bubbles: true }));
    await pass(60);
    expect(seen).toEqual(["pointerdown", "pointercancel"]);
    await pass(60);
    expect(container.querySelector("[data-seat-hold]")).toBeNull();
    expect(getByTestId("content").hasAttribute("data-seat-held")).toBe(false);
  });

  describe("with a second finger on the picture", () => {
    class Touch extends MouseEvent {
      pointerId: number;
      pointerType: string;
      isPrimary: boolean;
      constructor(type: string, init: MouseEventInit & { pointerId?: number; pointerType?: string; isPrimary?: boolean } = {}) {
        super(type, init);
        this.pointerId = init.pointerId ?? 0;
        this.pointerType = init.pointerType ?? "";
        this.isPrimary = init.isPrimary ?? false;
      }
    }
    const clearPresses = () => {
      for (let pointerId = 0; pointerId <= 99; pointerId += 1) {
        window.dispatchEvent(new Touch("pointercancel", { pointerId }));
      }
    };
    beforeEach(() => {
      clearPresses();
    });
    const setup = async () => {
      vi.stubGlobal("PointerEvent", Touch);
      const view = render(<Seat strayLand />);
      await pass(5000);
      const live = view.getByTestId("content").querySelector("button")!;
      const seen: string[] = [];
      for (const type of ["pointerdown", "pointerup", "pointercancel", "click"]) {
        live.addEventListener(type, (event) => seen.push(`${event.type}:${(event as Touch).pointerId}`));
      }
      view.container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);
      const hold = view.container.querySelector<HTMLElement>("[data-seat-hold]")!;
      vi.spyOn(document, "elementFromPoint").mockImplementation(() => (hold.style.display === "none" ? live : null));
      const picture = hold.querySelector("button")!;
      const touch = (type: string, pointerId: number) => picture.dispatchEvent(new Touch(type, { bubbles: true, cancelable: true, pointerId, clientX: 5, clientY: 5 }));
      return { hold: () => view.container.querySelector("[data-seat-hold]"), live, seen, touch, unmount: view.unmount };
    };
    afterEach(() => {
      clearPresses();
      vi.unstubAllGlobals();
    });

    it.each(["unchanged", "replaced"] as const)(
      "finishes a press released on the picture with the control %s, leaving nothing active",
      async (controlChange) => {
        vi.stubGlobal("PointerEvent", Touch);
        const { container, getByTestId } = render(<Seat strayLand />);
        await pass(5000);
        const content = getByTestId("content");
        const original = content.querySelector("button")!;
        const seen: string[] = [];
        for (const type of ["pointerup", "click", "pointercancel"]) original.addEventListener(type, () => seen.push(type));
        original.dispatchEvent(new Touch("pointerdown", { pointerId: 44, bubbles: true, cancelable: true }));
        content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        await pass(910);
        const hold = container.querySelector<HTMLElement>("[data-seat-hold]")!;
        expect(hold).not.toBeNull();
        let live = original;
        if (controlChange === "replaced") {
          live = original.cloneNode(true) as HTMLButtonElement;
          original.replaceWith(live);
        }
        hold.querySelector("button")!.dispatchEvent(new Touch("pointerup", { pointerId: 44, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
        hold.querySelector("button")!.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1, clientX: 5, clientY: 5 }));
        expect(seen).toEqual(controlChange === "replaced" ? ["pointercancel"] : []);
        // A following press with the same pointer ID must not call off the old control.
        live.dispatchEvent(new Touch("pointerdown", { pointerId: 44, bubbles: true, cancelable: true }));
        expect(seen).toEqual(controlChange === "replaced" ? ["pointercancel"] : []);
        window.dispatchEvent(new Touch("pointercancel", { pointerId: 44 }));
      },
    );

    it("replays a mouse drag across another control without transferring the click", async () => {
      const { hold, live, seen } = await setup();
      const other = live.parentElement!.appendChild(document.createElement("button"));
      const activated = vi.fn();
      other.onclick = activated;
      live.addEventListener("pointermove", () => seen.push("move"));
      vi.mocked(document.elementFromPoint).mockImplementation((x) => x > 50 ? other : live);
      const button = hold()!.querySelector("button")!;
      for (const type of ["pointerdown", "pointermove", "pointerup", "click"]) {
        button.dispatchEvent(new Touch(type, { bubbles: true, pointerId: 81, clientX: type === "pointerdown" ? 5 : 90 }));
      }
      await pass(160);
      expect(seen).toEqual(["pointerdown:81", "move", "pointerup:81"]);
      expect(activated).not.toHaveBeenCalled();
    });

    it.each(["same", "seat", "object", "prompt", "prompt after up"] as const)(
      "checks the captured pointer before native release and click: %s", async (change) => {
        const { seen, live, touch, hold } = await setup();
        const original = useGameStore.getState().waitingFor;
        const swapPrompt = () => useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
        try {
          touch("pointerdown", 7);
          await pass(60);
          expect(seen).toEqual(["pointerdown:7"]);
          // Capture sends these events to the live button, bypassing the copy.
          if (change === "seat") live.closest("[data-play-surface]")!.setAttribute("data-play-surface", "1");
          if (change === "object") live.closest("[data-permanent-card]")!.setAttribute("data-object-incarnation", "2");
          if (change === "prompt") swapPrompt();
          live.dispatchEvent(new Touch("pointerup", { pointerId: 7, bubbles: true, cancelable: true }));
          if (change === "prompt after up") swapPrompt();
          live.dispatchEvent(new Touch("click", { pointerId: 7, bubbles: true, cancelable: true }));
          expect(seen).toEqual(change === "same" ? ["pointerdown:7", "pointerup:7", "click:7"]
            : change === "prompt after up" ? ["pointerdown:7", "pointerup:7", "pointercancel:7"]
            : ["pointerdown:7", "pointercancel:7"]);
          await pass(110);
          expect(hold()).toBeNull();
        } finally {
          useGameStore.setState({ waitingFor: original });
        }
      },
    );

    const nativePointer = (node: Element, type: string, pointerId: number) =>
      node.dispatchEvent(new Touch(type, { pointerId, bubbles: true, cancelable: true }));

    for (const route of ["live", "picture"] as const) {
      it.each(["refresh", "late rewind notice", "new prompt", "new decision", "new window", "lost permission", "different submitter"])(
        `validates a ${route} press across an engine snapshot: %s`, async (change) => {
          const original = useGameStore.getState();
          const publish = (fresh: boolean) => {
            const changed = (kind: string) => fresh && change === kind;
            const state = gameStateFactory.build();
            state.derived = {
              ...state.derived,
              waiting_for_identity: changed("new prompt") ? "other" : "prompt",
              priority_window_identity: changed("new window") ? 1 : 0,
            };
            const viewer = recommendedPassView("pass", changed("different submitter") ? 1 : 0);
            viewer.canSubmit = !changed("lost permission");
            viewer.interactionIds = [(changed("new decision") ? "second" : "first") as InteractionId];
            // Overflow can omit the opportunities without losing the published IDs.
            viewer.opportunities = [];
            expect(useGameStore.getState().commitEngineSnapshot({
              state, seq: original.lastCommittedSeq + Number(fresh) + 1,
              legalResult: { actions: [], autoPassRecommended: false, viewerInteraction: viewer },
            })).toBe(true);
          };
          try {
            publish(false);
            const { live, seen, touch } = await setup();
            const deliver = (type: string) => route === "live" ? nativePointer(live, type, 88) : touch(type, 88);
            deliver("pointerdown");
            if (route === "picture") {
              deliver("pointerup");
              deliver("click");
            }
            const prior = useGameStore.getState();
            act(() => {
              publish(true);
              if (change === "late rewind notice") useGameStore.setState({ rewindCount: original.rewindCount + 1 });
            });
            expect(useGameStore.getState().waitingFor).not.toBe(prior.waitingFor);
            expect(useGameStore.getState().viewerInteraction).not.toBe(prior.viewerInteraction);
            if (route === "live") {
              deliver("pointerup");
              deliver("click");
            }
            await pass(160);
            expect(seen).toEqual(change === "refresh" || change === "late rewind notice" ? ["pointerdown:88", "pointerup:88", "click:88"]
              : route === "picture" ? [] : ["pointerdown:88", "pointercancel:88"]);
          } finally {
            useGameStore.setState(original, true);
          }
        },
      );
    }

    it.each(["live", "picture"])("matches pending compatibility clicks by control in one %s seat", async (route) => {
      vi.stubGlobal("PointerEvent", Touch);
      const view = render(<Seat strayLand />);
      const content = view.getByTestId("content");
      const first = content.querySelector("button")!;
      const second = content.appendChild(document.createElement("button"));
      const clicked: string[] = [];
      first.onclick = () => { clicked.push("first"); };
      second.onclick = () => { clicked.push("second"); };
      await pass(5000);
      if (route === "picture") {
        content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        await pass(910);
        vi.spyOn(document, "elementFromPoint").mockImplementation((x) => x === 1 ? first : second);
      }
      const surface = route === "picture" ? view.container.querySelector("[data-seat-hold]")! : content;
      const buttons = surface.querySelectorAll("button");
      for (const id of [1, 2]) {
        for (const type of ["pointerdown", "pointerup"]) {
          buttons[id - 1].dispatchEvent(new Touch(type, { pointerId: id, clientX: id, bubbles: true }));
        }
      }
      for (const id of [2, 1]) {
        buttons[id - 1].dispatchEvent(new MouseEvent("click", { clientX: id, detail: 1, bubbles: true, cancelable: true }));
      }
      await pass(160);
      expect(clicked).toEqual(["second", "first"]);
    });

    it.each(["Tab", "timeout", "unmount"])("cancels a stale capture and rejects its late lift and click after %s", async (teardown) => {
      const { live, touch, seen, hold, unmount } = await setup();
      live.addEventListener("pointerdown", (e) => live.setPointerCapture(e.pointerId));
      touch("pointerdown", 7);
      await pass(60);
      expect(live.hasPointerCapture(7)).toBe(true);
      let target: HTMLElement = live;
      if (teardown !== "unmount") live.closest("[data-permanent-card]")!.setAttribute("data-object-incarnation", "2");
      if (teardown === "Tab") document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
      else if (teardown === "timeout") await pass(3700);
      else {
        unmount();
        target = render(<Seat strayLand />).getByRole("button");
        for (const type of ["pointerup", "click"]) target.addEventListener(type, () => seen.push(type));
      }
      expect(hold()).toBeNull();
      expect(seen).toEqual(["pointerdown:7", "pointercancel:7"]);
      nativePointer(target, "pointerup", 7);
      nativePointer(target, "click", 7);
      expect(seen).toEqual(["pointerdown:7", "pointercancel:7"]);
      expect(live.hasPointerCapture(7)).toBe(false);
    });

    it.each(["Tab", "timeout"])("keeps a fresh replayed capture after the picture ends via %s", async (teardown) => {
      const { live, touch, seen, hold } = await setup();
      live.addEventListener("pointerdown", (e) => live.setPointerCapture(e.pointerId));
      touch("pointerdown", 7);
      await pass(60);
      if (teardown === "Tab") document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
      else await pass(3700);
      expect(hold()).toBeNull();
      expect(live.hasPointerCapture(7)).toBe(true);
      nativePointer(live, "pointerup", 7);
      nativePointer(live, "click", 7);
      expect(seen).toEqual(["pointerdown:7", "pointerup:7", "click:7"]);
    });

    it.each(["unchanged", "stale during trial", "stale after trial"])(
      "keeps authority for an ordinary press across a routine refit: %s", async (change) => {
        vi.stubGlobal("PointerEvent", Touch);
        const { container, getByTestId } = render(<Seat strayLand />);
        await pass(5000);
        const content = getByTestId("content");
        const live = content.querySelector("button")!;
        const card = live.closest("[data-permanent-card]")!;
        const seen: string[] = [];
        for (const type of ["pointerup", "pointercancel", "click"]) live.addEventListener(type, () => seen.push(type));
        nativePointer(live, "pointerdown", 8);
        live.setPointerCapture(8);
        // The *other* row regroups. The picture runs to completion without
        // receiving an event or taking ownership of the existing capture.
        content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        await pass(910);
        expect(container.querySelector("[data-seat-hold]")).not.toBeNull();
        if (change === "stale during trial") card.setAttribute("data-object-incarnation", "2");
        await pass(500);
        expect(container.querySelector("[data-seat-hold]")).toBeNull();
        expect(live.hasPointerCapture(8)).toBe(change !== "stale during trial");
        expect(seen).toEqual(change === "stale during trial" ? ["pointercancel"] : []);
        if (change === "stale after trial") card.setAttribute("data-object-incarnation", "2");
        nativePointer(live, "pointerup", 8);
        nativePointer(live, "click", 8);
        expect(seen).toEqual(change === "unchanged" ? ["pointerup", "click"] : ["pointercancel"]);
      },
    );

    it.each(["before", "during"])("does not evict another seat's newer capture started %s deferred picture replay", async (when) => {
      const { touch, seen, hold, live: first } = await setup();
      const other = render(<Seat strayLand={false} />).container;
      other.firstElementChild!.setAttribute("data-play-surface", "1");
      const live = other.querySelector("button")!;
      const received: string[] = [];
      for (const type of ["pointerup", "pointercancel", "click"]) live.addEventListener(type, () => received.push(type));
      const start = () => {
        nativePointer(live, "pointerdown", 31);
        live.setPointerCapture(31);
      };
      if (when === "during") first.addEventListener("pointerdown", start, { once: true });
      for (const type of ["pointerdown", "pointerup", "click"]) touch(type, 31);
      if (when === "before") start();
      await pass(60);
      expect(received).toEqual([]);
      expect(live.hasPointerCapture(31)).toBe(true);
      expect(hold()).toBeNull();
      expect(seen).toEqual(when === "before" ? [] : ["pointerdown:31", "pointercancel:31"]);
      live.closest("[data-permanent-card]")!.setAttribute("data-object-incarnation", "2");
      nativePointer(live, "pointerup", 31);
      nativePointer(live, "click", 31);
      expect(received).toEqual(["pointercancel"]);
    });

    it.each(["unchanged", "between clicks", "rejected click", "after clicks"])(
      "validates the control's double-click sequence: %s", async (change) => {
        vi.stubGlobal("PointerEvent", Touch);
        const { getByRole } = render(<Seat strayLand={false} />);
        const live = getByRole("button");
        live.dataset.objectId = "10";
        const activate = vi.fn();
        live.addEventListener("dblclick", activate);
        for (const detail of [1, 2]) {
          if (detail === 2 && change === "between clicks") live.dataset.objectId = "11";
          nativePointer(live, "pointerdown", 32);
          nativePointer(live, "pointerup", 32);
          if (detail === 2 && change === "rejected click") live.dataset.objectIncarnation = "2";
          live.dispatchEvent(new Touch("click", { detail, pointerId: 32, bubbles: true, cancelable: true }));
        }
        if (change === "after clicks") live.dataset.objectIncarnation = "2";
        live.dispatchEvent(new MouseEvent("dblclick", { detail: 2, bubbles: true, cancelable: true }));
        expect(activate).toHaveBeenCalledTimes(change === "unchanged" ? 1 : 0);
      },
    );

    it("does not overwrite a nested down when the superseded outer down reaches the seat", async () => {
      vi.stubGlobal("PointerEvent", Touch);
      const { container } = render(<><Seat strayLand={false} /><Seat strayLand={false} /></>);
      const [first, second] = container.querySelectorAll("button");
      const seen: string[] = [];
      first.addEventListener("pointerdown", () => seen.push("first"));
      first.addEventListener("pointercancel", () => nativePointer(second, "pointerdown", 34), { once: true });
      for (const type of ["pointerdown", "pointerup", "click"]) second.addEventListener(type, () => seen.push(type));
      nativePointer(first, "pointerdown", 34);
      // A replacement down cancels the old owner in window capture. Its
      // cancellation handler starts an even newer press before bubbling.
      nativePointer(first, "pointerdown", 34);
      nativePointer(second, "pointerup", 34);
      nativePointer(second, "click", 34);
      expect(seen).toEqual(["first", "pointerdown", "pointerup", "click"]);
    });

    it("does not expire a newer press started synchronously by the old press's cancellation", async () => {
      vi.stubGlobal("PointerEvent", Touch);
      const { container } = render(<><Seat strayLand={false} /><Seat strayLand={false} /></>);
      const [first, second] = container.querySelectorAll("button");
      const seen: string[] = [];
      for (const type of ["pointerdown", "pointerup", "pointercancel", "click"]) second.addEventListener(type, () => seen.push(type));
      first.addEventListener("pointercancel", () => nativePointer(second, "pointerdown", 33), { once: true });
      nativePointer(first, "pointerdown", 33);
      first.closest("[data-permanent-card]")!.setAttribute("data-object-incarnation", "2");
      nativePointer(first, "pointerup", 33);
      expect(seen).toEqual(["pointerdown"]);
      await pass(1100);
      second.closest("[data-permanent-card]")!.setAttribute("data-object-incarnation", "2");
      nativePointer(second, "pointerup", 33);
      nativePointer(second, "click", 33);
      expect(seen).toEqual(["pointerdown", "pointercancel"]);
    });

    it("checks a native capture that started before the picture existed", async () => {
      vi.stubGlobal("PointerEvent", Touch);
      const { container, getByTestId } = render(<Seat strayLand />);
      const live = getByTestId("content").querySelector("button")!;
      const original = useGameStore.getState().waitingFor;
      const seen: string[] = [];
      for (const type of ["pointerup", "pointercancel", "click"]) live.addEventListener(type, () => seen.push(type));
      await pass(5000);
      nativePointer(live, "pointerdown", 8);
      live.setPointerCapture(8);
      container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);
      expect(container.querySelector("[data-seat-hold]")).not.toBeNull();
      try {
        useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
        nativePointer(live, "pointerup", 8);
        nativePointer(live, "click", 8);
        expect(seen).toEqual(["pointercancel"]);
        expect(live.hasPointerCapture(8)).toBe(false);
      } finally {
        useGameStore.setState({ waitingFor: original });
      }
    });

    it.each([true, false])("keeps the capture owner when its hit child is replaced (stale: %s)", async (stale) => {
      const { live, seen, touch } = await setup();
      const artwork = document.createElement("span");
      live.replaceChildren(artwork);
      vi.mocked(document.elementFromPoint).mockReturnValue(artwork);
      touch("pointerdown", 11);
      await pass(60);
      live.setPointerCapture(11);
      live.replaceChildren(document.createElement("img"));
      if (stale) live.closest("[data-permanent-card]")!.setAttribute("data-object-incarnation", "3");
      nativePointer(live, "pointerup", 11);
      nativePointer(live, "click", 11);
      expect(seen).toEqual(stale ? ["pointerdown:11", "pointercancel:11"] : ["pointerdown:11", "pointerup:11", "click:11"]);
    });

    it.each(["picture", "live"])("refuses an ID-less click after two simultaneous releases on the %s", async (where) => {
      const { seen, touch, live, hold } = await setup();
      touch("pointerdown", 21);
      touch("pointerdown", 22);
      await pass(60);
      for (const id of [21, 22]) {
        if (where === "picture") touch("pointerup", id);
        else nativePointer(live, "pointerup", id);
      }
      const target = where === "picture" ? hold()!.querySelector("button")! : live;
      target.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
      expect(seen).toEqual(["pointerdown:21", "pointerdown:22", "pointerup:21", "pointerup:22"]);
      // Check before the next 900ms refit creates another picture.
      await pass(110);
      expect(hold()).toBeNull();
      await pass(1000);
    });

    it("gives the first touch its click after a second touch has come and gone", async () => {
      const { hold, seen, touch } = await setup();
      touch("pointerdown", 1);
      await pass(60);
      touch("pointerdown", 2);
      touch("pointerup", 2);
      touch("click", 2);
      await pass(300);
      expect(hold(), "the second touch ended the first one's gesture").not.toBeNull();
      touch("pointerup", 1);
      touch("click", 1);
      expect(seen).toEqual(["pointerdown:1", "pointerdown:2", "pointerup:2", "click:2", "pointerup:1", "click:1"]);
      expect(hold()).toBeNull();
    });

    it("leaves a cancelled first touch without a click, whatever the second touch did", async () => {
      const { hold, seen, touch } = await setup();
      touch("pointerdown", 1);
      await pass(60);
      touch("pointerdown", 2);
      touch("pointerup", 2);
      touch("click", 2);
      await pass(300);
      expect(hold(), "the second touch ended the first one's gesture").not.toBeNull();
      touch("pointercancel", 1);
      expect(seen).toEqual(["pointerdown:1", "pointerdown:2", "pointerup:2", "click:2", "pointercancel:1"]);
      expect(hold()).toBeNull();
    });

    const lift = (pointerId: number) => window.dispatchEvent(new Touch("pointerup", { pointerId }));

    it("gives the first touch its click when another pointer lifts off the picture before the rows have settled back", async () => {
      const { hold, seen, touch } = await setup();
      touch("pointerdown", 1);
      touch("pointerdown", 2);
      lift(2);
      await pass(60);
      touch("pointerup", 1);
      touch("click", 1);
      // The pointer that left is called off on the control, so no long press goes on counting.
      expect(seen).toEqual(["pointerdown:1", "pointerdown:2", "pointercancel:2", "pointerup:1", "click:1"]);
      expect(hold(), "the lift before the replay began stranded the picture").toBeNull();
    });

    it("lets go of the picture once its only touch is cancelled past it", async () => {
      const { hold, touch } = await setup();
      touch("pointerdown", 1);
      await pass(60);
      window.dispatchEvent(new Touch("pointercancel", { pointerId: 1 }));
      await pass(300);
      expect(hold()).toBeNull();
    });

    it("sends one pointercancel to a removed pressed control's row when the press is cancelled at the window", async () => {
      const { live, seen, touch } = await setup();
      const row = live.closest("[data-battlefield-row]")!;
      const rowCancels = vi.fn();
      row.addEventListener("pointercancel", rowCancels);
      touch("pointerdown", 12);
      await pass(60);
      expect(seen).toContain("pointerdown:12");
      live.remove();
      window.dispatchEvent(new Touch("pointercancel", { pointerId: 12 }));
      expect(rowCancels).toHaveBeenCalledTimes(1);
    });

    it("lets go of a finger whose lift was lost once the other has lifted", async () => {
      const { hold, touch } = await setup();
      touch("pointerdown", 1);
      await pass(60);
      touch("pointerdown", 2);
      lift(2);
      await pass(300);
      expect(hold()).not.toBeNull();
      await pass(4000);
      expect(hold(), "one lift cancelled the watchdog for the other").toBeNull();
    });

    it("keeps the picture for a second finger that lands while an earlier release waits for its click", async () => {
      const { hold, touch } = await setup();
      touch("pointerdown", 1);
      touch("pointerup", 1);
      await pass(60);
      await pass(50);
      touch("pointerdown", 2);
      await pass(100);
      expect(hold(), "an earlier timer removed the picture under the second finger").not.toBeNull();
    });

    it("gives a click without a pointer id, made before the rows have settled back, to the gesture already released", async () => {
      const { hold, seen, touch } = await setup();
      touch("pointerdown", 1);
      touch("pointerdown", 2);
      touch("pointerup", 1);
      document.querySelector("[data-seat-hold] button")!.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
      await pass(300);
      expect(hold(), "the click retired the finger that is still down").not.toBeNull();
      touch("pointerup", 2);
      touch("click", 2);
      expect(seen.filter((entry) => entry.startsWith("click"))).toHaveLength(2);
      expect(hold()).toBeNull();
    });

    it("replays two clicks of one pointer made before the rows have settled back", async () => {
      const { hold, seen, touch } = await setup();
      for (const type of ["pointerdown", "pointerup", "click", "pointerdown", "pointerup", "click"]) touch(type, 1);
      await pass(60);
      expect(seen).toEqual(["pointerdown:1", "pointerup:1", "click:1", "pointerdown:1", "pointerup:1", "click:1"]);
      expect(hold()).toBeNull();
    });

    it("gives a click without a pointer id to the gesture already released", async () => {
      const { hold, seen, touch } = await setup();
      touch("pointerdown", 1);
      await pass(60);
      touch("pointerdown", 2);
      touch("pointerup", 1);
      document.querySelector("[data-seat-hold] button")!.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
      expect(seen.filter((entry) => entry.startsWith("click"))).toHaveLength(1);
      lift(2);
      await pass(300);
      expect(hold(), "the click retired the finger that is still down").toBeNull();
    });

    it.each([
      ["pointerup", "unchanged"],
      ["pointerup", "replaced"],
      ["pointercancel", "unchanged"],
      ["pointercancel", "replaced"],
    ] as const)(
      "ends a press lifted with %s over another seat's picture with the control %s",
      async (liftType, controlChange) => {
        vi.stubGlobal("PointerEvent", Touch);
        const { container } = render(<><Seat strayLand surface="0" /><Seat strayLand surface="1" /></>);
        await pass(5000);
        const contentA = container.querySelector<HTMLElement>('[data-play-surface="0"] [data-testid="content"]')!;
        const contentB = container.querySelector<HTMLElement>('[data-play-surface="1"] [data-testid="content"]')!;
        const originalA = contentA.querySelector("button")!;
        const liveB = contentB.querySelector("button")!;
        const seenA: string[] = [];
        for (const type of ["pointerup", "pointercancel", "click"]) {
          originalA.addEventListener(type, () => seenA.push(type));
        }
        originalA.dispatchEvent(new Touch("pointerdown", { pointerId: 44, bubbles: true, cancelable: true }));
        let replacement: HTMLButtonElement | undefined;
        if (controlChange === "replaced") {
          replacement = originalA.cloneNode(true) as HTMLButtonElement;
          originalA.replaceWith(replacement);
        }
        contentB.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        await pass(910);
        const pictureB = container.querySelector<HTMLElement>('[data-play-surface="1"] [data-seat-hold] button')!;
        expect(pictureB).not.toBeNull();
        pictureB.dispatchEvent(new Touch(liftType, { pointerId: 44, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
        const expectedA = liftType === "pointerup" && controlChange === "replaced" ? ["pointercancel"] : [];
        expect(seenA).toEqual(expectedA);
        if (liftType === "pointerup" && controlChange === "replaced") {
          const acted = vi.fn();
          replacement!.addEventListener("click", acted);
          const late = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
          replacement!.dispatchEvent(late);
          expect(late.defaultPrevented).toBe(true);
          expect(acted).not.toHaveBeenCalled();
        }
        const acceptedB = vi.fn();
        liveB.addEventListener("click", acceptedB);
        liveB.dispatchEvent(new Touch("pointerdown", { pointerId: 44, bubbles: true, cancelable: true }));
        expect(seenA).toEqual(expectedA);
        const clickB = new Touch("click", { pointerId: 44, bubbles: true, cancelable: true });
        expect(liveB.dispatchEvent(clickB)).toBe(true);
        expect(clickB.defaultPrevented).toBe(false);
        expect(acceptedB).toHaveBeenCalledTimes(1);
        expect(seenA).toEqual(expectedA);
      },
    );

    it("drops a stale replayed press at once when the picture sees pointercancel", async () => {
      const { live, seen, touch } = await setup();
      const original = useGameStore.getState().waitingFor;
      try {
        touch("pointerdown", 7);
        await pass(60);
        useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
        touch("pointercancel", 7);
        expect(seen).toEqual(["pointerdown:7", "pointercancel:7"]);
        const click = new Touch("click", { pointerId: 7, bubbles: true, cancelable: true });
        expect(live.dispatchEvent(click)).toBe(true);
        expect(click.defaultPrevented).toBe(false);
        expect(seen).toEqual(["pointerdown:7", "pointercancel:7", "click:7"]);
      } finally {
        useGameStore.setState({ waitingFor: original });
      }
    });

    it.each(["compatibility", "pointer", "expiry"] as const)(
      "leaves only the timed click guard after a stale picture release (%s)",
      async (probe) => {
        const { live, seen, touch } = await setup();
        const original = useGameStore.getState().waitingFor;
        try {
          touch("pointerdown", 7);
          await pass(60);
          useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
          touch("pointerup", 7);
          expect(seen).toEqual(["pointerdown:7", "pointercancel:7"]);
          if (probe === "expiry") {
            await pass(1001);
            const click = new Touch("click", { pointerId: 7, bubbles: true, cancelable: true });
            expect(live.dispatchEvent(click)).toBe(true);
            expect(click.defaultPrevented).toBe(false);
            expect(seen).toEqual(["pointerdown:7", "pointercancel:7", "click:7"]);
            return;
          }
          const click = probe === "compatibility"
            ? new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 })
            : new Touch("click", { pointerId: 7, bubbles: true, cancelable: true });
          expect(live.dispatchEvent(click)).toBe(false);
          expect(click.defaultPrevented).toBe(true);
          expect(seen).toEqual(["pointerdown:7", "pointercancel:7"]);
          await pass(1001);
        } finally {
          useGameStore.setState({ waitingFor: original });
        }
      },
    );

    it("keeps a newer press started by the cancelled control's handler", async () => {
      const { live, seen, touch } = await setup();
      const original = useGameStore.getState().waitingFor;
      const other = live.parentElement!.appendChild(document.createElement("button"));
      const received: string[] = [];
      for (const type of ["pointerdown", "pointerup", "click"]) {
        other.addEventListener(type, (event) => received.push(`${event.type}:${(event as Touch).pointerId}`));
      }
      live.addEventListener("pointercancel", () => {
        other.dispatchEvent(new Touch("pointerdown", { pointerId: 7, bubbles: true, cancelable: true }));
      }, { once: true });
      try {
        touch("pointerdown", 7);
        await pass(60);
        useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
        touch("pointerup", 7);
        expect(seen).toEqual(["pointerdown:7", "pointercancel:7"]);
        expect(received).toEqual(["pointerdown:7"]);
        await pass(1001);
        useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 0 } } });
        const click = new Touch("click", { pointerId: 7, bubbles: true, cancelable: true });
        expect(other.dispatchEvent(click)).toBe(false);
        expect(click.defaultPrevented).toBe(true);
        expect(received).toEqual(["pointerdown:7"]);
      } finally {
        useGameStore.setState({ waitingFor: original });
      }
    });

    it.each(["pointerup", "pointercancel"])(
      "leaves a press started by the cancelled control's handler to its own lift, after a %s over another picture",
      async (liftType) => {
        vi.stubGlobal("PointerEvent", Touch);
        const view = render(<><Seat strayLand surface="0" /><Seat strayLand surface="1" /></>);
        await pass(5000);
        const contentA = view.container.querySelector<HTMLElement>('[data-play-surface="0"] [data-testid="content"]')!;
        const contentB = view.container.querySelector<HTMLElement>('[data-play-surface="1"] [data-testid="content"]')!;
        const liveA = contentA.querySelector("button")!;
        const liveB = contentB.querySelector("button")!;
        for (const content of [contentA, contentB]) {
          content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        }
        await pass(910);
        const holdA = view.container.querySelector<HTMLElement>('[data-play-surface="0"] [data-seat-hold]')!;
        const holdB = view.container.querySelector<HTMLElement>('[data-play-surface="1"] [data-seat-hold]')!;
        expect(holdA).not.toBeNull();
        expect(holdB).not.toBeNull();
        vi.spyOn(document, "elementFromPoint").mockImplementation(() => {
          if (holdA.style.display === "none") return liveA;
          if (holdB.style.display === "none") return liveB;
          return null;
        });
        const id = 72;
        const other = liveA.parentElement!.appendChild(document.createElement("button"));
        const activated = vi.fn();
        other.addEventListener("click", activated);
        liveA.addEventListener("pointercancel", () => {
          other.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true }));
        }, { once: true });
        const original = useGameStore.getState().waitingFor;
        try {
          holdA.querySelector("button")!.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
          await pass(60);
          holdB.querySelector("button")!.dispatchEvent(new Touch(liftType, { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
          await pass(1001);
          useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
          const click = new Touch("click", { pointerId: id, bubbles: true, cancelable: true });
          expect(other.dispatchEvent(click)).toBe(false);
          expect(click.defaultPrevented).toBe(true);
          expect(activated).not.toHaveBeenCalled();
        } finally {
          useGameStore.setState({ waitingFor: original });
          window.dispatchEvent(new Touch("pointercancel", { pointerId: id }));
        }
      },
    );

    it("ends a rejected queued gesture when its terminal event is replayed", async () => {
      const { live, touch } = await setup();
      const original = useGameStore.getState().waitingFor;
      try {
        live.addEventListener("pointerdown", () => {
          useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
        }, { once: true });
        touch("pointerdown", 9);
        touch("pointermove", 9);
        touch("pointerup", 9);
        await pass(60);
        await pass(1001);
        const click = new Touch("click", { pointerId: 9, bubbles: true, cancelable: true });
        expect(live.dispatchEvent(click)).toBe(true);
        expect(click.defaultPrevented).toBe(false);
      } finally {
        useGameStore.setState({ waitingFor: original });
      }
    });

    it.each(["before", "after"] as const)(
      "ends a press lifted over another seat's picture %s the rows settle",
      async (when) => {
        vi.stubGlobal("PointerEvent", Touch);
        const view = render(<><Seat strayLand surface="0" /><Seat strayLand surface="1" /></>);
        await pass(5000);
        const contentA = view.container.querySelector<HTMLElement>('[data-play-surface="0"] [data-testid="content"]')!;
        const contentB = view.container.querySelector<HTMLElement>('[data-play-surface="1"] [data-testid="content"]')!;
        const liveA = contentA.querySelector("button")!;
        const liveB = contentB.querySelector("button")!;
        for (const content of [contentA, contentB]) {
          content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        }
        await pass(910);
        const holdA = view.container.querySelector<HTMLElement>('[data-play-surface="0"] [data-seat-hold]')!;
        const holdB = view.container.querySelector<HTMLElement>('[data-play-surface="1"] [data-seat-hold]')!;
        expect(holdA).not.toBeNull();
        expect(holdB).not.toBeNull();
        vi.spyOn(document, "elementFromPoint").mockImplementation(() => {
          if (holdA.style.display === "none") return liveA;
          if (holdB.style.display === "none") return liveB;
          return null;
        });
        const seenA: string[] = [];
        liveA.addEventListener("pointercancel", () => seenA.push("pointercancel"));
        const id = 71;
        try {
          holdA.querySelector("button")!.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
          if (when === "after") await pass(60);
          holdB.querySelector("button")!.dispatchEvent(new Touch("pointerup", { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
          await pass(60);
          expect(seenA).toEqual(["pointercancel"]);
          expect(view.container.querySelector('[data-play-surface="0"] [data-seat-hold]')).toBeNull();
          const owed = seenA.length;
          await pass(1001);
          liveB.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true }));
          expect(seenA).toHaveLength(owed);
        } finally {
          window.dispatchEvent(new Touch("pointercancel", { pointerId: id }));
        }
      },
    );

    const twoSeats = async () => {
      vi.stubGlobal("PointerEvent", Touch);
      const view = render(<><Seat strayLand surface="0" /><Seat strayLand surface="1" /></>);
      await pass(5000);
      const { container } = view;
      const contentA = container.querySelector<HTMLElement>('[data-play-surface="0"] [data-testid="content"]')!;
      const contentB = container.querySelector<HTMLElement>('[data-play-surface="1"] [data-testid="content"]')!;
      const liveA = contentA.querySelector("button")!;
      const liveB = contentB.querySelector("button")!;
      const holdA = () => container.querySelector<HTMLElement>('[data-play-surface="0"] [data-seat-hold]');
      const holdB = () => container.querySelector<HTMLElement>('[data-play-surface="1"] [data-seat-hold]');
      return { container, contentA, contentB, liveA, liveB, holdA, holdB };
    };

    const mockHit = (container: HTMLElement, under: () => Element | null) => {
      vi.spyOn(document, "elementFromPoint").mockImplementation(() => {
        const hidden = Array.from(container.querySelectorAll<HTMLElement>("[data-seat-hold]")).some((picture) => picture.style.display === "none");
        return hidden ? under() : null;
      });
    };

    const trackWindowSignals = () => {
      const added = vi.spyOn(window, "addEventListener");
      return () => added.mock.calls.flatMap(([type, , options]) => {
        const signal = typeof options === "object" && options ? options.signal : undefined;
        return signal && (type.startsWith("pointer") || type.startsWith("click")) ? [signal] : [];
      });
    };

    const controlSwap = (original: HTMLButtonElement) => {
      let current: HTMLButtonElement | null = original;
      return {
        change(kind: "current" | "replaced" | "removed") {
          if (kind === "replaced") {
            const replacement = original.cloneNode(true) as HTMLButtonElement;
            original.replaceWith(replacement);
            current = replacement;
          }
          if (kind === "removed") {
            original.remove();
            current = null;
          }
        },
        under: () => current,
      };
    };

    const replayedPressOverLiveArea = async (controlChange: "removed" | "replaced", liftType: "pointerup" | "pointercancel") => {
      vi.stubGlobal("PointerEvent", Touch);
      const view = render(<><Seat strayLand surface="0" /><Seat strayLand surface="1" /></>);
      await pass(5000);
      const contentA = view.container.querySelector<HTMLElement>('[data-play-surface="0"] [data-testid="content"]')!;
      const contentB = view.container.querySelector<HTMLElement>('[data-play-surface="1"] [data-testid="content"]')!;
      const original = contentA.querySelector("button")!;
      const liveB = contentB.querySelector("button")!;
      const seenA: string[] = [];
      for (const type of ["pointerdown", "pointerup", "pointercancel", "click"]) {
        original.addEventListener(type, () => seenA.push(type));
      }
      let under: Element | null = original;
      mockHit(view.container, () => under);
      contentA.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);
      const picture = view.container.querySelector<HTMLElement>('[data-play-surface="0"] [data-seat-hold] button')!;
      expect(picture).not.toBeNull();
      const id = 56;
      picture.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
      await pass(60);
      expect(seenA).toContain("pointerdown");
      let replacement: HTMLButtonElement | undefined;
      if (controlChange === "replaced") {
        replacement = original.cloneNode(true) as HTMLButtonElement;
        original.replaceWith(replacement);
        under = replacement;
      } else {
        original.remove();
        under = null;
      }
      liveB.dispatchEvent(new Touch(liftType, { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
      await pass(200);
      return {
        container: view.container, contentA, original, replacement, liveB, seenA, id,
        holdA: () => view.container.querySelector<HTMLElement>('[data-play-surface="0"] [data-seat-hold]'),
      };
    };

    it.each(
      (["pointerup", "pointercancel"] as const).flatMap((liftType) =>
        (["removed", "replaced"] as const).map((controlChange) => [controlChange, liftType] as const)),
    )(
      "clears the picture when a replayed press's control is %s and its pointer ends with %s over a live area",
      async (controlChange, liftType) => {
        const run = await replayedPressOverLiveArea(controlChange, liftType);
        try {
          expect(run.holdA()).toBeNull();
          expect(run.seenA.filter((type) => type === "pointercancel")).toHaveLength(1);
          expect(run.seenA).not.toContain("click");
          if (liftType === "pointerup") {
            const other = run.contentA.appendChild(document.createElement("button"));
            const clicked = vi.fn();
            other.addEventListener("click", clicked);
            const late = new Touch("click", { pointerId: run.id, bubbles: true, cancelable: true });
            expect(other.dispatchEvent(late)).toBe(false);
            expect(late.defaultPrevented).toBe(true);
            expect(clicked).not.toHaveBeenCalled();
          } else {
            const accepted = vi.fn();
            run.liveB.addEventListener("click", accepted);
            run.liveB.dispatchEvent(new Touch("pointerdown", { pointerId: run.id, bubbles: true, cancelable: true }));
            const click = new Touch("click", { pointerId: run.id, bubbles: true, cancelable: true });
            expect(run.liveB.dispatchEvent(click)).toBe(true);
            expect(click.defaultPrevented).toBe(false);
            expect(accepted).toHaveBeenCalledTimes(1);
          }
          expect(run.seenA.filter((type) => type === "pointercancel")).toHaveLength(1);
        } finally {
          window.dispatchEvent(new Touch("pointercancel", { pointerId: run.id }));
        }
      },
    );

    it("refuses an ID-less late click on the replacement after a replayed press lifts over a live area", async () => {
      const run = await replayedPressOverLiveArea("replaced", "pointerup");
      try {
        const clicked = vi.fn();
        run.replacement!.addEventListener("click", clicked);
        const late = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
        expect(run.replacement!.dispatchEvent(late)).toBe(false);
        expect(late.defaultPrevented).toBe(true);
        expect(clicked).not.toHaveBeenCalled();
      } finally {
        window.dispatchEvent(new Touch("pointercancel", { pointerId: run.id }));
      }
    });

    type PictureEnd = "pointerup" | "pointercancel";
    type PicturePlace = "own picture" | "another seat's picture" | "live area" | "outside the window" | "own live control";
    type PictureWhen = "before the replay" | "after the replay";
    type ControlChange = "current" | "replaced" | "removed" | "with a new decision";

    const expectedPictureCancels = (
      endType: PictureEnd, place: PicturePlace, when: PictureWhen, controlChange: ControlChange,
    ): 0 | 1 => {
      if (when === "before the replay") {
        if (controlChange !== "current") return 0;
        return place === "own picture" && endType === "pointerup" ? 0 : 1;
      }
      if (controlChange !== "current") {
        return place === "own live control" && endType === "pointercancel" && controlChange === "with a new decision" ? 0 : 1;
      }
      if (place === "own picture") return endType === "pointerup" ? 0 : 1;
      if (place === "own live control") return 0;
      return 1;
    };

    const expectedLiveCancels = (endType: PictureEnd, controlChange: ControlChange): 0 | 1 =>
      endType === "pointerup" && controlChange !== "current" ? 1 : 0;

    const liftReplayedPicturePress = async (place: PicturePlace, controlChange: Exclude<ControlChange, "current">) => {
      const { container, contentA, contentB, liveA, liveB, holdA, holdB } = await twoSeats();
      const swap = controlSwap(liveA);
      mockHit(container, swap.under);
      const started = vi.fn();
      liveA.addEventListener("pointerdown", started);
      contentA.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      if (place === "another seat's picture") contentB.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);
      const pictureA = holdA()!.querySelector("button")!;
      const pictureB = place === "another seat's picture" ? holdB()?.querySelector("button") ?? null : null;
      expect(pictureA).not.toBeNull();
      if (place === "another seat's picture") expect(pictureB).not.toBeNull();
      const id = 62;
      pictureA.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
      await pass(60);
      expect(started, "the replayed press never reached the live control").toHaveBeenCalledTimes(1);
      if (controlChange === "with a new decision") {
        useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
      } else {
        swap.change(controlChange);
      }
      const replacement = swap.under();
      const target = place === "own picture" ? pictureA
        : place === "another seat's picture" ? pictureB!
        : place === "own live control" ? (controlChange === "removed" ? contentA : swap.under()!)
        : place === "live area" ? liveB
        : document.documentElement;
      target.dispatchEvent(new Touch("pointerup", { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
      return { liveB, replacement, id };
    };

    it.each(
      (["pointerup", "pointercancel"] as const).flatMap((endType) =>
        (["own picture", "another seat's picture", "live area", "outside the window", "own live control"] as const).flatMap((place) =>
          (["before the replay", "after the replay"] as const).flatMap((when) =>
            (["current", "replaced", "removed", "with a new decision"] as const).map((controlChange) => [endType, place, when, controlChange] as const)))),
    )(
      "press on the picture ends: %s, %s, %s, control %s",
      async (endType, place, when, controlChange) => {
        const { container, contentA, contentB, liveA, liveB, holdA, holdB } = await twoSeats();
        const seen = vi.fn();
        const started = vi.fn();
        const pointerups = vi.fn();
        liveA.addEventListener("pointercancel", seen);
        liveA.addEventListener("pointerdown", started);
        liveA.addEventListener("pointerup", pointerups);
        const swap = controlSwap(liveA);
        mockHit(container, swap.under);
        const signals = trackWindowSignals();
        const originalWaitingFor = useGameStore.getState().waitingFor;
        contentA.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        if (place === "another seat's picture") contentB.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
        await pass(910);
        const pictureA = holdA()!.querySelector("button")!;
        const pictureB = place === "another seat's picture" ? holdB()?.querySelector("button") ?? null : null;
        expect(pictureA).not.toBeNull();
        if (place === "another seat's picture") expect(pictureB).not.toBeNull();
        const id = 62;
        const cardSeen: PointerEvent[] = [];
        const documentSeen: PointerEvent[] = [];
        const documentAbort = new AbortController();
        liveA.closest("[data-permanent-card]")!.addEventListener("pointercancel", (event) => {
          cardSeen.push(event as PointerEvent);
        });
        document.addEventListener("pointercancel", (event) => {
          documentSeen.push(event as PointerEvent);
        }, { signal: documentAbort.signal });
        try {
          const signalsBeforeDown = signals().length;
          pictureA.dispatchEvent(new Touch("pointerdown", {
            pointerId: id, pointerType: "touch", isPrimary: true, bubbles: true, cancelable: true, clientX: 5, clientY: 5,
          }));
          let guardSignals: AbortSignal[] = [];
          if (when === "after the replay") {
            await pass(60);
            expect(started, "the replayed press never reached the live control").toHaveBeenCalledTimes(1);
            guardSignals = signals().slice(signalsBeforeDown);
            expect(guardSignals.length, "the guard added no window listeners for the replayed press").toBeGreaterThan(0);
          }
          if (controlChange === "with a new decision") {
            useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
          } else {
            swap.change(controlChange);
          }
          const target = place === "own picture" ? pictureA
            : place === "another seat's picture" ? pictureB!
            : place === "own live control" ? (controlChange === "removed" ? contentA : swap.under()!)
            : place === "live area" ? liveB
            : document.documentElement;
          const endEvent = new Touch(endType, { pointerId: id, pointerType: "touch", isPrimary: true, bubbles: true, cancelable: true, clientX: 5, clientY: 5 });
          const pointerupsBefore = pointerups.mock.calls.length;
          target.dispatchEvent(endEvent);
          if (when === "after the replay") {
            if (endType === "pointercancel") {
              for (const signal of guardSignals) expect(signal.aborted, "a guard listener stayed registered after a cancel").toBe(true);
            } else {
              for (const signal of guardSignals) expect(signal.aborted, "a guard listener ended before its grace").toBe(false);
            }
          }
          let elapsed = 0;
          while (holdA() && elapsed < 300) {
            await pass(10);
            elapsed += 10;
          }
          expect(holdA(), "picture of the pressed seat stayed").toBeNull();
          if (controlChange === "current" && endType === "pointerup"
            && (place === "own picture" || (place === "own live control" && when === "after the replay"))) {
            expect(pointerups.mock.calls.length, "the control did not receive the pointerup").toBeGreaterThan(pointerupsBefore);
          }
          if (elapsed < 1010) await pass(1010 - elapsed);
          if (when === "after the replay") {
            for (const signal of guardSignals) expect(signal.aborted, "a guard listener stayed registered").toBe(true);
          }
          const otherCancels = () => seen.mock.calls.filter(([event]) => event !== endEvent).length;
          const expected = expectedPictureCancels(endType, place, when, controlChange);
          expect(otherCancels()).toBe(expected);
          const liveOther = seen.mock.calls.map(([event]) => event as PointerEvent).filter((event) => event !== endEvent);
          // A detached control's own cancel cannot bubble, so the helper sends
          // the nearest connected ancestor's cancel too; the card and document
          // still hear exactly one either way.
          const cardOther = cardSeen.filter((event) => event !== endEvent);
          const documentOther = documentSeen.filter((event) => event !== endEvent);
          expect(cardOther).toHaveLength(expected);
          expect(documentOther).toHaveLength(expected);
          for (const event of [...liveOther, ...cardOther, ...documentOther]) {
            expect(event.pointerType).toBe("touch");
            expect(event.isPrimary).toBe(true);
          }
          const cancels = otherCancels();
          liveB.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true }));
          expect(otherCancels()).toBe(cancels);
        } finally {
          documentAbort.abort();
          useGameStore.setState({ waitingFor: originalWaitingFor });
          window.dispatchEvent(new Touch("pointercancel", { pointerId: id }));
        }
      },
    );

    it.each(
      (["pointerup", "pointercancel"] as const).flatMap((endType) =>
        (["own control", "own picture", "another seat's picture", "live area", "outside the window"] as const).flatMap((place) =>
          (["current", "replaced", "removed", "with a new decision"] as const).map((controlChange) => [endType, place, controlChange] as const))),
    )(
      "press on the live seat ends: %s, %s, control %s",
      async (endType, place, controlChange) => {
        const { container, contentA, contentB, liveA, liveB } = await twoSeats();
        const seen = vi.fn();
        liveA.addEventListener("pointercancel", seen);
        const swap = controlSwap(liveA);
        mockHit(container, swap.under);
        const signals = trackWindowSignals();
        const originalWaitingFor = useGameStore.getState().waitingFor;
        const id = 63;
        const cardSeen: PointerEvent[] = [];
        const documentSeen: PointerEvent[] = [];
        const documentAbort = new AbortController();
        liveA.closest("[data-permanent-card]")!.addEventListener("pointercancel", (event) => {
          cardSeen.push(event as PointerEvent);
        });
        document.addEventListener("pointercancel", (event) => {
          documentSeen.push(event as PointerEvent);
        }, { signal: documentAbort.signal });
        try {
          const signalsBeforeDown = signals().length;
          liveA.dispatchEvent(new Touch("pointerdown", {
            pointerId: id, pointerType: "touch", isPrimary: true, bubbles: true, cancelable: true, clientX: 5, clientY: 5,
          }));
          const guardSignals = signals().slice(signalsBeforeDown);
          expect(guardSignals.length, "no guard signal was collected").toBeGreaterThan(0);
          if (place === "own picture") {
            contentA.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
            await pass(910);
          }
          if (place === "another seat's picture") {
            contentB.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
            await pass(910);
          }
          if (controlChange === "with a new decision") {
            useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
          } else {
            swap.change(controlChange);
          }
          const target = place === "own control" ? (controlChange === "removed" ? contentA : swap.under()!)
            : place === "own picture" ? container.querySelector<HTMLElement>('[data-play-surface="0"] [data-seat-hold] button')!
            : place === "another seat's picture" ? container.querySelector<HTMLElement>('[data-play-surface="1"] [data-seat-hold] button')!
            : place === "live area" ? liveB
            : document.documentElement;
          const endEvent = new Touch(endType, { pointerId: id, pointerType: "touch", isPrimary: true, bubbles: true, cancelable: true, clientX: 5, clientY: 5 });
          target.dispatchEvent(endEvent);
          if (endType === "pointercancel") {
            for (const signal of guardSignals) expect(signal.aborted, "a guard listener stayed registered after a cancel").toBe(true);
          } else {
            for (const signal of guardSignals) expect(signal.aborted, "a guard listener ended before its grace").toBe(false);
          }
          await pass(1010);
          for (const signal of guardSignals) expect(signal.aborted, "a guard listener stayed registered").toBe(true);
          const otherCancels = () => seen.mock.calls.filter(([event]) => event !== endEvent).length;
          const expected = expectedLiveCancels(endType, controlChange);
          expect(otherCancels()).toBe(expected);
          const liveOther = seen.mock.calls.map(([event]) => event as PointerEvent).filter((event) => event !== endEvent);
          // A detached control's own cancel cannot bubble, so the helper sends
          // the nearest connected ancestor's cancel too; the card and document
          // still hear exactly one either way.
          const cardOther = cardSeen.filter((event) => event !== endEvent);
          const documentOther = documentSeen.filter((event) => event !== endEvent);
          expect(cardOther).toHaveLength(expected);
          expect(documentOther).toHaveLength(expected);
          for (const event of [...liveOther, ...cardOther, ...documentOther]) {
            expect(event.pointerType).toBe("touch");
            expect(event.isPrimary).toBe(true);
          }
          const cancels = otherCancels();
          liveB.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true }));
          expect(otherCancels()).toBe(cancels);
        } finally {
          documentAbort.abort();
          useGameStore.setState({ waitingFor: originalWaitingFor });
          window.dispatchEvent(new Touch("pointercancel", { pointerId: id }));
        }
      },
    );

    it.each(
      (["own picture", "another seat's picture", "live area", "outside the window", "own live control"] as const).flatMap((place) =>
        (["replaced", "removed", "with a new decision"] as const).map((controlChange) => [place, controlChange] as const)),
    )(
      "refuses a pointer-ID click on the other seat after a replayed press on the picture ends with pointerup: %s, control %s",
      async (place, controlChange) => {
        const originalWaitingFor = useGameStore.getState().waitingFor;
        try {
          const { liveB, id } = await liftReplayedPicturePress(place, controlChange);
          const clicked = vi.fn();
          liveB.addEventListener("click", clicked);
          const click = new Touch("click", { pointerId: id, bubbles: true, cancelable: true });
          expect(liveB.dispatchEvent(click)).toBe(false);
          expect(click.defaultPrevented).toBe(true);
          expect(clicked).not.toHaveBeenCalled();
        } finally {
          useGameStore.setState({ waitingFor: originalWaitingFor });
          window.dispatchEvent(new Touch("pointercancel", { pointerId: 62 }));
        }
      },
    );

    it.each(["own picture", "another seat's picture", "live area", "outside the window", "own live control"] as const)(
      "refuses an ID-less click on the replacement after a replayed press on the picture ends with pointerup: %s",
      async (place) => {
        const originalWaitingFor = useGameStore.getState().waitingFor;
        try {
          const { replacement } = await liftReplayedPicturePress(place, "replaced");
          expect(replacement).not.toBeNull();
          const clicked = vi.fn();
          replacement!.addEventListener("click", clicked);
          const late = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
          expect(replacement!.dispatchEvent(late)).toBe(false);
          expect(late.defaultPrevented).toBe(true);
          expect(clicked).not.toHaveBeenCalled();
        } finally {
          useGameStore.setState({ waitingFor: originalWaitingFor });
          window.dispatchEvent(new Touch("pointercancel", { pointerId: 62 }));
        }
      },
    );

    const attachedPress = async (route: "live" | "picture") => {
      vi.stubGlobal("PointerEvent", Touch);
      const view = render(<Seat strayLand />);
      await pass(5000);
      const content = view.getByTestId("content");
      const host = content.querySelector<HTMLElement>('[data-permanent-card="1"]')!;
      const attachment = document.createElement("div");
      attachment.className = "attachment-card";
      attachment.dataset.permanentCard = "9";
      attachment.dataset.objectIncarnation = "1";
      attachment.append(document.createElement("span"));
      host.append(attachment);
      const seen = { host: [] as string[], attachment: [] as string[] };
      for (const [name, node] of [["host", host], ["attachment", attachment]] as const) {
        for (const type of ["pointerup", "pointercancel", "click"]) {
          node.addEventListener(type, (event) => {
            if (event.target === node) seen[name].push(type);
          });
        }
      }
      content.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
      await pass(910);
      const hold = view.container.querySelector<HTMLElement>("[data-seat-hold]")!;
      const pictureAttachment = hold.querySelector<Element>(".attachment-card")!;
      vi.spyOn(document, "elementFromPoint").mockImplementation(() => (hold.style.display === "none" ? attachment : pictureAttachment));
      const id = 73;
      const press = async () => {
        if (route === "live") nativePointer(attachment, "pointerdown", id);
        else {
          pictureAttachment.dispatchEvent(new Touch("pointerdown", { pointerId: id, bubbles: true, cancelable: true, clientX: 5, clientY: 5 }));
          await pass(60);
        }
        attachment.setPointerCapture(id);
        nativePointer(attachment, "gotpointercapture", id);
        host.setPointerCapture(id);
        nativePointer(host, "gotpointercapture", id);
      };
      return { view, content, host, attachment, seen, hold, press, id };
    };
    const fire = (node: Element, type: string, pointerId?: number, detail = 1) => {
      const event = pointerId === undefined
        ? new MouseEvent(type, { bubbles: true, cancelable: true, detail })
        : new Touch(type, { bubbles: true, cancelable: true, pointerId, detail });
      node.dispatchEvent(event);
      return event;
    };

    it.each(["live", "picture"] as const)(
      "delivers a captured press's lift and click on the host (%s)",
      async (route) => {
        const { host, seen, press, id } = await attachedPress(route);
        await press();
        const up = fire(host, "pointerup", id);
        expect(up.defaultPrevented).toBe(false);
        const click = fire(host, "click", id);
        expect(click.defaultPrevented).toBe(false);
        expect(seen.host).toEqual(["pointerup", "click"]);
        expect(seen.attachment).toEqual([]);
      },
    );

    it.each(["live", "picture"] as const)(
      "delivers a click on the attachment after a captured press lifts on the host (%s)",
      async (route) => {
        const { host, attachment, seen, press, id } = await attachedPress(route);
        await press();
        expect(fire(host, "pointerup", id).defaultPrevented).toBe(false);
        const click = fire(attachment, "click", id);
        expect(click.defaultPrevented).toBe(false);
        expect(seen.host).toEqual(["pointerup"]);
        expect(seen.attachment).toEqual(["click"]);
      },
    );

    it.each((["live", "picture"] as const).flatMap((route) =>
      (["host", "attachment"] as const).map((target) => [target, route] as const)))(
      "delivers an ID-less click on the %s after a %s press lifts on the host",
      async (target, route) => {
        const { host, attachment, seen, press, id } = await attachedPress(route);
        await press();
        expect(fire(host, "pointerup", id).defaultPrevented).toBe(false);
        const click = fire(target === "host" ? host : attachment, "click");
        expect(click.defaultPrevented).toBe(false);
        expect(seen.host).toEqual(target === "host" ? ["pointerup", "click"] : ["pointerup"]);
        expect(seen.attachment).toEqual(target === "attachment" ? ["click"] : []);
      },
    );

    it.each((["live", "picture"] as const).flatMap((route) =>
      (["attachment", "host"] as const).flatMap((stale) =>
        (["host", "attachment"] as const).flatMap((late) =>
          (["pointer", "compatibility"] as const).map((kind) => [route, stale, late, kind] as const)))))(
      "refuses a captured press (%s): stale %s, late %s %s click",
      async (route, stale, late, kind) => {
        const { host, attachment, seen, press, id } = await attachedPress(route);
        await press();
        if (stale === "attachment") attachment.dataset.objectIncarnation = "2";
        else host.dataset.objectIncarnation = "2";
        const up = fire(host, "pointerup", id);
        expect(up.defaultPrevented).toBe(true);
        expect(seen.host).not.toContain("pointerup");
        expect(seen.attachment).not.toContain("pointerup");
        expect(seen.attachment.filter((type) => type === "pointercancel")).toHaveLength(1);
        expect(seen.host).not.toContain("pointercancel");
        const click = fire(late === "host" ? host : attachment, "click", kind === "pointer" ? id : undefined);
        expect(click.defaultPrevented).toBe(true);
        expect(seen.host).not.toContain("click");
        expect(seen.attachment).not.toContain("click");
      },
    );

    it.each(["live", "picture"] as const)(
      "refuses a click on a third control with the captured press's pointer ID (%s)",
      async (route) => {
        const { host, content, press, id } = await attachedPress(route);
        const third = content.appendChild(document.createElement("button"));
        const clicked = vi.fn();
        third.addEventListener("click", clicked);
        await press();
        expect(fire(host, "pointerup", id).defaultPrevented).toBe(false);
        const click = fire(third, "click", id);
        expect(click.defaultPrevented).toBe(true);
        expect(clicked).not.toHaveBeenCalled();
      },
    );

    it("clears the picture within 300 ms of a replayed captured press lifting on the host", async () => {
      const { view, host, press, id } = await attachedPress("picture");
      await press();
      fire(host, "pointerup", id);
      await pass(300);
      expect(view.container.querySelector("[data-seat-hold]")).toBeNull();
    });

    it("accepts a double click on the host through a captured press", async () => {
      const { host, press, id } = await attachedPress("live");
      const dblclicked = vi.fn();
      host.addEventListener("dblclick", dblclicked);
      await press();
      expect(fire(host, "pointerup", id).defaultPrevented).toBe(false);
      expect(fire(host, "click", id, 1).defaultPrevented).toBe(false);
      await press();
      expect(fire(host, "pointerup", id).defaultPrevented).toBe(false);
      expect(fire(host, "click", id, 2).defaultPrevented).toBe(false);
      const dbl = fire(host, "dblclick", id, 2);
      expect(dbl.defaultPrevented).toBe(false);
      expect(dblclicked).toHaveBeenCalledTimes(1);
    });
  });

  it("fits a mounted split pane again when Mutavault animates, and gives the size back when it stops", async () => {
    // Mutavault: "{1}: This land becomes a 2/2 creature with all creature types until end of turn. It's still a land."
    const mutavault = gameObjectFactory.land().named("Mutavault").onBattlefield().ownedBy(1).withId(7).build();
    const state = (animated: boolean) => gameStateFactory.withPlayers(0, 1).withObjects(animated
      ? { ...mutavault, power: 2, toughness: 2, card_types: { ...mutavault.card_types, core_types: ["Land", "Creature"] } }
      : mutavault).priority(0).build();
    // A card is drawn at the zoom of the seat holding it, in a 200px pane that does not zoom. In the creature row it starts at 180px:
    // it reaches the pane's edge (200.25px with the layout's rounding) only at a zoom of 200.25 / 230. In the lands row it fits at any zoom.
    const zoomOf = (element: Element) => {
      for (let node: Element | null = element; node; node = node.parentElement) {
        const zoom = (node as HTMLElement).style?.zoom;
        if (zoom) return Number(zoom);
      }
      return 1;
    };
    vi.mocked(Element.prototype.getBoundingClientRect).mockImplementation(function (this: Element) {
      if (this.matches("[data-permanent-card]")) {
        const zoom = zoomOf(this);
        return new DOMRect(this.closest('[data-battlefield-row="creatures"]') ? 180 * zoom : 0, 0, 50 * zoom, 50 * zoom);
      }
      return new DOMRect(0, 0, 200, 200);
    });
    const largestFit = 200.25 / 230;
    // The search from 0.85 (what a tilted corner is worth at most) to full size halves seven times.
    const step = 0.15 / 2 ** 7;
    useGameStore.setState({ gameState: state(false) });
    const { container } = render(<Pane />);
    const zoom = () => container.querySelector<HTMLElement>('[data-testid="player-area-1"] > [data-tap-through], [data-testid="player-area-1"] > .flex-col')!.style.zoom;
    await pass(5000);
    expect(zoom()).toBe("");
    act(() => useGameStore.setState({ gameState: state(true) }));
    expect(container.querySelector('[data-battlefield-row="creatures"] [data-permanent-card="7"]')).not.toBeNull();
    await pass(5000);
    // The largest size that fits, to the search's precision: not clipped, and no smaller than the card needs.
    expect(Number(zoom()), "still clipped").toBeLessThanOrEqual(largestFit);
    expect(Number(zoom()), "shrunk more than the card needs").toBeGreaterThan(largestFit - step - 1e-9);
    const small = zoom();
    await pass(5000);
    expect(zoom()).toBe(small);
    act(() => useGameStore.setState({ gameState: state(false) }));
    await pass(5000);
    expect(zoom()).toBe("");
    await pass(5000);
    expect(zoom()).toBe("");
    useGameStore.setState({ gameState: null });
  });

  const throughDamage = { BeginCombat: 1, DeclareAttackers: 1, DeclareBlockers: 1, CombatDamage: 1 };
  // Aurelia, the Warleader: "Whenever Aurelia attacks for the first time each turn, untap all creatures you control. After this
  // phase, there is an additional combat phase." Her first combat's end of combat step leads straight into the added one.
  it.each([
    ["the first combat ends before another begins", { turn: 3, steps: { ...throughDamage, EndCombat: 1 } }],
    ["a combat ends and the next combat begins in the same turn", { turn: 3, steps: { ...throughDamage, BeginCombat: 2, EndCombat: 1 } }],
    ["a turn begins", { turn: 4, steps: { Untap: 1 } }],
  ] satisfies [string, Moment][])("gives a seat left small back its full size when %s", async (_name, boundary) => {
    // The step shown never changes, no permanent leaves, nothing regroups and the pane keeps its size; no events arrive. Only the
    // engine's own counts move: the turn, and the steps begun in it.
    const bears = gameObjectFactory.creature().named("Grizzly Bears").onBattlefield().ownedBy(1).withId(7).build();
    const state = ({ turn, steps }: Moment) => ({
      ...gameStateFactory.withPlayers(0, 1).withObjects(bears).inPhase("BeginCombat").priority(0).build(),
      turn_number: turn, steps_started_this_turn: steps,
    });
    useGameStore.setState({ gameState: state({ turn: 3, steps: { BeginCombat: 1 } }), events: [] });
    // While `misread`, the fit sees the card past the pane's edge at any size (a passing card it should not have counted).
    let misread = true;
    vi.mocked(Element.prototype.getBoundingClientRect).mockImplementation(function (this: Element) {
      if (this.matches("[data-permanent-card]")) return new DOMRect(misread ? 180 : 0, 0, 50, 50);
      return new DOMRect(0, 0, 200, 200);
    });
    const { container } = render(<Pane />);
    const zoom = () => container.querySelector<HTMLElement>('[data-testid="player-area-1"] > [data-tap-through], [data-testid="player-area-1"] > .flex-col')!.style.zoom;
    await pass(5000);
    expect(zoom(), "the misread look did not shrink the seat").not.toBe("");
    misread = false;
    await pass(5000);
    expect(zoom(), "something else gave the size back").not.toBe("");
    // Other steps beginning in the same combat leave it as it is.
    act(() => useGameStore.setState({ gameState: state({ turn: 3, steps: throughDamage }) }));
    await pass(5000);
    expect(zoom()).not.toBe("");
    act(() => useGameStore.setState({ gameState: state(boundary) }));
    await pass(5000);
    expect(zoom()).toBe("");
    useGameStore.setState({ gameState: null });
  });

  it.each([
    ["let go past the picture before a quick one", { seen: true, held: false, later: false }],
    ["let go past the picture before a held one", { seen: true, held: true, later: false }],
    ["whose end was never seen before a quick one", { seen: false, held: false, later: false }],
    ["already replayed, whose end was never seen, before a quick one", { seen: false, held: false, later: true }],
  ])("calls off a card's press %s is replayed on the same card", async (_name, { seen, held, later }) => {
    const mutavault = gameObjectFactory.land().named("Mutavault").onBattlefield().ownedBy(1).withId(7).build();
    const state = (animated: boolean) => gameStateFactory.withPlayers(0, 1).withObjects(animated
      ? { ...mutavault, power: 2, toughness: 2, card_types: { ...mutavault.card_types, core_types: ["Land", "Creature"] } }
      : mutavault).priority(0).build();
    vi.mocked(Element.prototype.getBoundingClientRect).mockImplementation(function (this: Element) {
      if (this.matches("[data-permanent-card]")) return new DOMRect(this.closest('[data-battlefield-row="creatures"]') ? 180 : 0, 0, 50, 50);
      return new DOMRect(0, 0, 200, 200);
    });
    useGameStore.setState({ gameState: state(true) });
    const { container } = render(<Pane />);
    await pass(5000);
    // It stops being a creature: the seat is measured again behind its picture.
    act(() => useGameStore.setState({ gameState: state(false) }));
    await pass(920);
    const hold = container.querySelector<HTMLElement>("[data-seat-hold]")!;
    const card = container.querySelector('[data-permanent-card="7"]')!;
    vi.spyOn(document, "elementFromPoint").mockImplementation(() => (hold.style.display === "none" ? card : hold));
    const reached: string[] = [];
    for (const type of ["pointerdown", "pointerup", "pointercancel", "click"]) card.addEventListener(type, () => reached.push(type));
    const shown: (number | null)[] = [];
    const unsubscribe = useUiStore.subscribe((now, before) => {
      if (now.previewSticky && !before.previewSticky) shown.push(now.inspectedObjectId);
    });
    const mouse = (type: string, to: EventTarget) => to.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, pointerType: "mouse", isPrimary: true, button: 0, clientX: 5, clientY: 5 }));
    const picturedCard = hold.querySelector("[data-board-surface]")!;
    mouse("pointerdown", picturedCard);
    if (seen) mouse("pointerup", window);
    if (later) await pass(60);
    mouse("pointerdown", picturedCard);
    await pass(100);
    expect(reached).toEqual(["pointerdown", "pointercancel", "pointerdown"]);
    if (!held) {
      mouse("pointerup", hold.isConnected ? picturedCard : card);
      mouse("click", hold.isConnected ? picturedCard : card);
    }
    await pass(2000);
    unsubscribe();
    const selected = useUiStore.getState().selectedObjectId;
    useUiStore.setState({ previewSticky: false, inspectedObjectId: null, selectedObjectId: null });
    useGameStore.setState({ gameState: null });
    // The first press shows nothing. The second does what it would alone: held, it opens the card's preview; let go, it selects it.
    expect(shown).toEqual(held ? [7] : []);
    expect(selected).toBe(held ? null : 7);
    expect(reached.slice(3)).toEqual(held ? [] : ["pointerup", "click"]);
  });

  // framer-motion's drag listens on window and ignores events that are not primary.
  // The browser test `a layout drag started on a card ends when the card goes stale`
  // drives the real drag; this one pins the event it needs.
  const refusedDragCancel = async (pointerType: "mouse" | "touch", button: number) => {
    const originalGameState = useGameStore.getState().gameState;
    const originalWaitingFor = useGameStore.getState().waitingFor;
    const state = gameStateFactory.withPlayers(0, 1).withObjects(
      gameObjectFactory.creature().onBattlefield().build(),
    ).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    const cancels: PointerEvent[] = [];
    const abort = new AbortController();
    window.addEventListener("pointercancel", (event) => cancels.push(event as PointerEvent), { signal: abort.signal });
    try {
      const { getByTestId } = render(<Seat strayLand={false} />);
      await pass(5000);
      const target = getByTestId("content").querySelector("button")!;
      expect(target.closest("[data-permanent-card]")).not.toBeNull();
      const id = pointerType === "mouse" ? 91 : 92;
      const pointer = (type: string, x: number, y: number) => new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId: id, pointerType, isPrimary: true, button,
        buttons: 1, clientX: x, clientY: y,
      });
      act(() => {
        target.dispatchEvent(pointer("pointerdown", 5, 5));
        target.dispatchEvent(pointer("pointermove", 60, 60));
        useGameStore.setState({ waitingFor: { type: "Priority", data: { player: 1 } } });
        target.dispatchEvent(pointer("pointerup", 60, 60));
      });
      expect(cancels).toHaveLength(1);
      return cancels[0];
    } finally {
      abort.abort();
      useGameStore.setState({ gameState: originalGameState, waitingFor: originalWaitingFor });
    }
  };

  it.each(["mouse", "touch"] as const)(
    "sends a refused drag lift's synthetic pointercancel to window as a primary %s event",
    async (pointerType) => {
      const button = 0;
      const cancel = await refusedDragCancel(pointerType, button);
      expect(cancel.pointerType).toBe(pointerType);
      expect(cancel.isPrimary).toBe(true);
      expect(cancel.button).toBe(button);
    },
  );

  it("sends a refused right press's synthetic pointercancel with button 2", async () => {
    const cancel = await refusedDragCancel("mouse", 2);
    expect(cancel.button).toBe(2);
  });
});
