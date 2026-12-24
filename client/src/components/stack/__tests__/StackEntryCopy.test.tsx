import { useRef } from "react";
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";

import { StackEntry } from "../StackEntry.tsx";
import { getStackCardSize } from "../../board/boardSizing.ts";
import { stackChipFontPx, stackCopyTagTopPx, stackFanStepPx } from "../stackLayout.ts";
import { COPY_PEEL_MS, useCopyPeel } from "../useCopyPeel.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import type { GameEvent } from "../../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

const motionState = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof import("framer-motion")>(),
  useReducedMotion: () => motionState.reduced,
}));

// Lightning Bolt (12) and the copies Reverberate made of it (20, 21).
const copied = (object_id: number): GameEvent => ({
  type: "SpellCopied",
  data: { card_id: 1, controller: 0, object_id, original_id: 12 },
});

const animate = vi.fn((_frames: Keyframe[], _options: KeyframeAnimationOptions) => ({ cancel: vi.fn() }) as unknown as Animation);
/** How the copy came in: lifted off the original, or as any entry arrives. */
const motions = () => animate.mock.calls.map(([frames]) => (frames.length === 3 ? "lifts off" : "arrives"));

function Entry({ id, speed = 1 }: { id: number; speed?: number }) {
  const ref = useRef<HTMLDivElement>(null);
  const flies = useCopyPeel(id, ref, speed);
  return <div ref={ref} data-stack-entry={id} data-flies={String(flies)} />;
}

/** Longer than a new flight would need to start: it waits for three still frames. */
const someFrames = async () => {
  for (let i = 0; i < 8; i++) await new Promise(requestAnimationFrame);
};

const flies = (container: HTMLElement, id: number) => container.querySelector(`[data-stack-entry="${id}"]`)?.getAttribute("data-flies");

beforeEach(() => {
  useGameStore.getState().reset();
  animate.mockClear();
  motionState.reduced = false;
  HTMLElement.prototype.animate = animate as unknown as HTMLElement["animate"];
});

afterEach(() => {
  cleanup();
  delete (HTMLElement.prototype as Partial<HTMLElement>).animate;
});

describe("a copied spell lifts off the original", () => {
  it("flies from the original to its own place", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("true");
    expect(flies(container, 12)).toBe("false");
    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
    expect(animate.mock.calls[0][1].duration).toBe(264);
    expect(COPY_PEEL_MS).toBe(264);
  });

  it("arrives as any entry does when the original leaves while it waits", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const view = render(<><Entry key={12} id={12} /><Entry key={20} id={20} /></>);
    view.rerender(<><Entry key={20} id={20} /></>);

    await waitFor(() => expect(motions()).toEqual(["arrives"]));
  });

  it.each([
    ["is leaving", <div key={12} data-stack-entry={12} data-stack-departing="" />],
    ["was never on the stack", null],
  ])("arrives as any entry does when the original %s", (_, original) => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    render(<>{original}<Entry id={20} /></>);

    expect(motions()).toEqual(["arrives"]);
  });

  it("arrives as any entry does when the original is scrolled out of sight", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const at = (top: number) => new DOMRect(0, top, 100, 100);
    const { container } = render(<><div data-testid="pile"><Entry id={12} /></div><Entry id={20} /></>);
    const pile = screen.getByTestId("pile");
    Object.defineProperty(pile, "scrollHeight", { value: 900 });
    pile.getBoundingClientRect = () => at(0);
    container.querySelector<HTMLElement>('[data-stack-entry="12"]')!.getBoundingClientRect = () => at(500);

    await waitFor(() => expect(motions()).toEqual(["arrives"]));
  });

  it("only shows itself when motion is switched off while it waits", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const view = render(<><Entry id={12} /><Entry id={20} /></>);
    const copy = view.container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    view.rerender(<><Entry id={12} /><Entry id={20} speed={0} /></>);

    await waitFor(() => expect(copy).not.toHaveAttribute("data-copy-peel"));
    expect(animate).not.toHaveBeenCalled();
  });

  it("stays hidden when the layout motion clears the card's inline visibility", async () => {
    // What framer-motion does to an entry whose pile changes size.
    const rule = /\[data-copy-peel="waiting"\] \{\s*visibility: hidden !important;/;
    expect(readFileSync("src/index.css", "utf8")).toMatch(rule);
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);
    const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    copy.style.visibility = "";

    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
  });

  it("leaves the mouse alone until it has landed", async () => {
    expect(readFileSync("src/index.css", "utf8")).toMatch(/\[data-copy-peel\],\s*\[data-copy-peel\] \* \{\s*pointer-events: none !important;/);
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);
    const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    await waitFor(() => expect(copy).toHaveAttribute("data-copy-peel", "flying"));

    const flight = animate.mock.results[0].value as Animation;
    flight.onfinish?.({} as AnimationPlaybackEvent);

    expect(copy).not.toHaveAttribute("data-copy-peel");
  });

  it("flies only the first of several copies of one spell", async () => {
    useGameStore.setState({ announcedEvents: [copied(20), copied(21)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} /><Entry id={21} /></>);

    expect(flies(container, 20)).toBe("true");
    expect(flies(container, 21)).toBe("false");
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
  });

  it("does not fly again when the card is drawn again", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const first = render(<><Entry id={12} /><Entry id={20} /></>);
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
    first.unmount();
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("false");
    expect(animate).toHaveBeenCalledTimes(1);
  });

  it("does not fly again when the speed changes", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const view = render(<><Entry id={12} /><Entry id={20} /></>);
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));

    view.rerender(<><Entry id={12} /><Entry id={20} speed={0.5} /></>);
    await someFrames();

    expect(animate).toHaveBeenCalledTimes(1);
  });

  it("does not fly late, when the card is first drawn long after the announcement", () => {
    const now = vi.spyOn(performance, "now").mockReturnValue(1000);
    useGameStore.setState({ announcedEvents: [copied(20)] });
    now.mockReturnValue(10_000);
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("false");
    now.mockRestore();
  });

  it("flies out of a group that holds the original", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    render(<><div data-stack-entry={11} data-grouped-ids="11 12" /><Entry id={20} /></>);

    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
  });

  it("plays nothing at animation speed 0", () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} speed={0} /></>);

    expect(flies(container, 20)).toBe("false");
    expect(animate).not.toHaveBeenCalled();
  });
});

const bolt = (flags: { is_copy?: boolean; is_token?: boolean }) => buildGameState({
  objects: buildObjectMap(buildGameObject({ id: 20, card_id: 1, zone: "Stack", name: "Lightning Bolt", ...flags })),
});
const boltEntry = buildStackEntry({ id: 20, source_id: 20, controller: 0, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
const card = (props: Partial<Parameters<typeof StackEntry>[0]> = {}) => (
  <StackEntry entry={boltEntry} index={0} isTop calloutOpen={false} calloutSide="left" cardSize={{ width: 120, height: 168 }} {...props} />
);

describe("a copy's card on the stack", () => {
  const show = (props: Parameters<typeof card>[0] = {}) => {
    useGameStore.setState({ gameState: bolt({ is_token: true }), announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} />{card(props)}</>);
    return container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
  };

  it("lifts off the original and plays no other entrance", async () => {
    const copy = show();
    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    // The entrance of any other entry starts transparent.
    expect(copy.style.opacity).not.toBe("0");
    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
  });

  it("simply appears with reduced motion", async () => {
    motionState.reduced = true;
    const copy = show();
    expect(copy).not.toHaveAttribute("data-copy-peel");
    await someFrames();
    expect(animate).not.toHaveBeenCalled();
  });

  it("simply appears on a stack too deep for entrances", async () => {
    const copy = show({ pacingMultiplier: 0 });
    expect(copy).not.toHaveAttribute("data-copy-peel");
    await someFrames();
    expect(animate).not.toHaveBeenCalled();
  });
});

describe("the Copy tag", () => {
  const show = (flags: { is_copy?: boolean; is_token?: boolean }) => {
    useGameStore.setState({ gameState: bolt(flags) });
    render(card());
  };

  it("stays on a card held after the copy ceased to exist", () => {
    const heldState = bolt({ is_token: true });
    useGameStore.setState({ gameState: buildGameState({ objects: {} }) });
    render(card({ heldState }));
    expect(screen.getByTestId("stack-copy-badge")).toBeInTheDocument();
  });

  it("stays while the card fades, its object gone", () => {
    show({ is_token: true });
    act(() => useGameStore.setState({ gameState: buildGameState({ objects: {} }) }));
    expect(screen.getByTestId("stack-copy-badge")).toBeInTheDocument();
  });

  // Three, five and nine on the stack, at 1080p, 1440p and 4K scale.
  it.each([1, 1.33, 2].flatMap((scale) => [3, 5, 9].map((count) => [count, scale])))(
    "clears the mana cost and the next card, %i on the stack at scale %f", (count, scale) => {
      const { width, height } = getStackCardSize(count, scale);
      const top = stackCopyTagTopPx(width, height);
      // The cost: 5% down, 6% of the width high, its backdrop 1% further.
      expect(top).toBeGreaterThan(height * 0.05 + width * 0.07);
      expect(top + stackChipFontPx(height) + 4).toBeLessThanOrEqual(stackFanStepPx(height));
    });

  it.each([["a token on the stack", { is_token: true }], ["a copy made to be cast", { is_copy: true }]])("is on %s", (_, flags) => {
    show(flags);
    expect(screen.getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
  });

  it("is not on a cast spell", () => {
    show({});
    expect(screen.queryByTestId("stack-copy-badge")).not.toBeInTheDocument();
  });
});
