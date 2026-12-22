import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { StackEntry } from "../StackEntry.tsx";
import { useCopyPeel } from "../useCopyPeel.ts";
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

// Lightning Bolt (12) and the copies Reverberate made of it (20, 21).
const copied = (object_id: number): GameEvent => ({
  type: "SpellCopied",
  data: { card_id: 1, controller: 0, object_id, original_id: 12 },
});

const animate = vi.fn(() => ({ cancel: vi.fn() }) as unknown as Animation);

function Entry({ id, speed = 1 }: { id: number; speed?: number }) {
  const ref = useRef<HTMLDivElement>(null);
  const flies = useCopyPeel(id, ref, speed);
  return <div ref={ref} data-stack-entry={id} data-flies={String(flies)} />;
}

const flies = (container: HTMLElement, id: number) => container.querySelector(`[data-stack-entry="${id}"]`)?.getAttribute("data-flies");

beforeEach(() => {
  useGameStore.getState().reset();
  animate.mockClear();
  HTMLElement.prototype.animate = animate;
});

afterEach(() => {
  cleanup();
  delete (HTMLElement.prototype as Partial<HTMLElement>).animate;
});

describe("a copied spell lifts off the original", () => {
  it("flies from the original to its own place", () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("true");
    expect(flies(container, 12)).toBe("false");
    expect(animate).toHaveBeenCalledTimes(1);
  });

  it("flies only the first of several copies of one spell", () => {
    useGameStore.setState({ announcedEvents: [copied(20), copied(21)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} /><Entry id={21} /></>);

    expect(flies(container, 20)).toBe("true");
    expect(flies(container, 21)).toBe("false");
    expect(animate).toHaveBeenCalledTimes(1);
  });

  it("does not fly again when the card is drawn again", () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const first = render(<><Entry id={12} /><Entry id={20} /></>);
    first.unmount();
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("false");
    expect(animate).toHaveBeenCalledTimes(1);
  });

  it("plays nothing at animation speed 0", () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} speed={0} /></>);

    expect(flies(container, 20)).toBe("false");
    expect(animate).not.toHaveBeenCalled();
  });
});

describe("the Copy tag", () => {
  const show = (is_copy: boolean) => {
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(buildGameObject({ id: 20, card_id: 1, zone: "Stack", name: "Lightning Bolt", is_copy })),
      }),
    });
    const entry = buildStackEntry({ id: 20, source_id: 20, controller: 0, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
    render(
      <StackEntry entry={entry} index={0} isTop calloutOpen={false} calloutSide="left" cardSize={{ width: 120, height: 168 }} />,
    );
  };

  it("is on a spell the engine marks as a copy", () => {
    show(true);
    expect(screen.getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
  });

  it("is not on a cast spell", () => {
    show(false);
    expect(screen.queryByTestId("stack-copy-badge")).not.toBeInTheDocument();
  });
});
