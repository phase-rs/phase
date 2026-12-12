import { cleanup, render, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState, buildPlayers } from "../../../test/factories/gameStateFactory.ts";
import { CompactStrip } from "../CompactStrip.tsx";

describe("CompactStrip", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders the engine's unbounded life as a green ∞ and keeps a finite seat numeric", () => {
    // Only `life_magnitude` is seeded, so no `UnboundedBadge` can supply the title.
    useGameStore.setState({
      gameState: buildGameState({
        derived: { life_magnitude: { 1: "Unbounded" }, life_projections: { "1": { tier: "High" } } },
      }),
    });

    const { getByTestId } = render(
      <>
        <CompactStrip playerId={0} />
        <CompactStrip playerId={1} />
      </>,
    );

    const readout = within(getByTestId("compact-strip-1")).getByText("∞");
    expect(readout).toHaveAttribute("title", "Unbounded life (∞)");
    expect(readout).toHaveAttribute("aria-label", "Unbounded life (∞)");
    expect(readout).toHaveClass("text-green-400");
    const finite = within(getByTestId("compact-strip-0")).getByText("20");
    expect(finite).not.toHaveAttribute("title");
  });

  it("draws the bar under a name-and-number row, as one bar per finite seat", () => {
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([{ id: 0, life: 20 }, { id: 1, life: 30 }]),
        derived: {
          life_projections: {
            "1": { tier: "High", bar: { starting: 20, filled: 20, layer: 1, layer_filled: 10, surplus: 10 } },
          },
        },
      }),
    });

    const { getByTestId } = render(<CompactStrip playerId={1} />);
    const strip = getByTestId("compact-strip-1");
    const bar = strip.querySelector("[data-life-bar]")!;
    const number = within(strip).getByText("30");

    expect(bar).not.toBeNull();
    // The number shares the name's row; the bar is the row's next sibling.
    expect(number.parentElement).toBe(strip.querySelector("[data-life-bar]")!.previousElementSibling);
    expect(bar.querySelector(".life-bar-over")).toHaveStyle({ width: "50%" });
  });

  it("renders a Horde seat's labeled deck count instead of its frozen life", () => {
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([
          { id: 0 },
          {
            id: 1,
            life: 100,
            has_no_life_total: true,
            library: Array.from({ length: 42 }, (_, n) => n + 1),
          },
        ]),
      }),
    });

    const { getByTestId } = render(<CompactStrip playerId={1} />);

    const strip = within(getByTestId("compact-strip-1"));
    expect(strip.getByText("42")).toBeInTheDocument();
    expect(strip.getByText("CARDS")).toBeInTheDocument();
    expect(strip.queryByText("100")).not.toBeInTheDocument();
  });
});
