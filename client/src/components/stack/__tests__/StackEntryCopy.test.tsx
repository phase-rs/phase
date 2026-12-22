import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";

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
  it("flies from the original to its own place", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("true");
    expect(flies(container, 12)).toBe("false");
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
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

    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
  });

  it("plays nothing at animation speed 0", () => {
    useGameStore.setState({ announcedEvents: [copied(20)] });
    const { container } = render(<><Entry id={12} /><Entry id={20} speed={0} /></>);

    expect(flies(container, 20)).toBe("false");
    expect(animate).not.toHaveBeenCalled();
  });
});

describe("the Copy tag", () => {
  const show = (flags: { is_copy?: boolean; is_token?: boolean }) => {
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(buildGameObject({ id: 20, card_id: 1, zone: "Stack", name: "Lightning Bolt", ...flags })),
      }),
    });
    const entry = buildStackEntry({ id: 20, source_id: 20, controller: 0, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } } });
    render(
      <StackEntry entry={entry} index={0} isTop calloutOpen={false} calloutSide="left" cardSize={{ width: 120, height: 168 }} />,
    );
  };

  it.each([["a token on the stack", { is_token: true }], ["a copy made to be cast", { is_copy: true }]])("is on %s", (_, flags) => {
    show(flags);
    expect(screen.getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
  });

  it("is not on a cast spell", () => {
    show({});
    expect(screen.queryByTestId("stack-copy-badge")).not.toBeInTheDocument();
  });
});
