import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { LifeProjection, LifeTier } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import {
  buildGameState,
  buildPlayers,
} from "../../../test/factories/gameStateFactory.ts";
import { LIFE_BAR_MIN_HEIGHT } from "../../../hooks/useLifeBarFits.ts";
import { LifeBar } from "../LifeBar.tsx";
import { LifeTotal } from "../LifeTotal.tsx";

// Resolved from this file's path: Vite rewrites `new URL("<relative>", import.meta.url)`
// to a root-relative URL, which readFileSync cannot open.
const STYLESHEET = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../../../index.css"), "utf8");

/** The declarations of the stylesheet's one rule whose selector is exactly `selector`. */
function declarationsOf(selector: string): Map<string, string> {
  const css = STYLESHEET.replace(/\/\*[\s\S]*?\*\//g, "");
  const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter((rule) => rule[1].trim() === selector);
  expect(rules, selector).toHaveLength(1);

  const declarations = new Map<string, string>();
  for (const declaration of rules[0][2].split(";")) {
    const colon = declaration.indexOf(":");
    if (colon > 0) {
      declarations.set(declaration.slice(0, colon).trim(), declaration.slice(colon + 1).trim());
    }
  }
  return declarations;
}

function setGameState(overrides: Parameters<typeof buildGameState>[0]) {
  useGameStore.setState({ gameState: buildGameState(overrides) });
}

/** A projection literal, as the engine publishes it. */
function projected(
  tier: LifeTier,
  starting: number,
  filled: number,
  layer = 0,
  layer_filled = 0,
  surplus = 0,
): LifeProjection {
  return { tier, bar: { starting, filled, layer, layer_filled, surplus } };
}

const FULL_20 = projected("High", 20, 20);

describe("LifeBar", () => {
  afterEach(() => {
    cleanup();
  });

  it("fills to the starting total and leaves the over-layer empty at full life", () => {
    setGameState({
      players: buildPlayers([{ id: 0, life: 20 }, { id: 1, life: 20 }]),
      derived: { life_projections: { "0": FULL_20, "1": FULL_20 } },
    });

    const { container } = render(<LifeBar playerId={0} />);
    const bar = container.querySelector("[data-life-bar]")!;

    expect(bar).not.toBeNull();
    expect(bar.querySelector(".life-bar-ghost")).toHaveStyle({ width: "100%" });
    expect(bar.querySelector(".life-bar-now")).toHaveStyle({ width: "100%" });
    expect(bar.querySelector(".life-bar-over")).toHaveStyle({ width: "0%" });
    expect(bar.querySelector(".life-bar-under")).toHaveStyle({ width: "0%" });
  });

  it("shows the shared side total on both the number and the bar", () => {
    // CR 810.9a: seat 0's own life (9) is not the number its plate shows — the
    // side's 15 is. Both the number and the bar read that published total, so
    // the number says 15 and the bar fills 50% of the side's starting 30.
    setGameState({
      players: buildPlayers([
        { id: 0, life: 9 },
        { id: 1, life: 6 },
      ]),
      derived: {
        shared_life: [{ current: 15, starting: 30, members: [0, 1] }],
        life_projections: { "0": projected("Mid", 30, 15), "1": projected("Mid", 30, 15) },
      },
    });

    const { container } = render(
      <>
        <LifeBar playerId={0} />
        <LifeTotal playerId={0} hideLabel />
      </>,
    );
    const bar = container.querySelector("[data-life-bar]")!;

    expect(screen.getByText("15")).toBeInTheDocument();
    expect(bar.querySelector(".life-bar-ghost")).toHaveStyle({ width: "50%" });
    expect(bar.querySelector(".life-bar-now")).toHaveStyle({ width: "50%" });
    expect(bar.querySelector(".life-bar-over")).toHaveStyle({ width: "0%" });
  });

  it("draws one bar per side in a four-seat 2HG table, identical for both members", () => {
    // CR 810.9a: sides [0,1] and [2,3] with asymmetric shares. Each member's
    // number and bar read the side's published total and starting total; the
    // other side does not move.
    setGameState({
      players: buildPlayers([
        { id: 0, life: 9 },
        { id: 1, life: 6 },
        { id: 2, life: 22 },
        { id: 3, life: 8 },
      ]),
      derived: {
        shared_life: [
          { current: 15, starting: 30, members: [0, 1] },
          { current: 30, starting: 30, members: [2, 3] },
        ],
        life_projections: {
          "0": projected("Mid", 30, 15),
          "1": projected("Mid", 30, 15),
          "2": projected("High", 30, 30),
          "3": projected("High", 30, 30),
        },
      },
    });

    const { container } = render(
      <>
        {[0, 1, 2, 3].map((seat) => (
          <div key={seat} data-seat={seat}>
            <LifeBar playerId={seat} />
            <LifeTotal playerId={seat} hideLabel />
          </div>
        ))}
      </>,
    );
    const now = (seat: number) =>
      container
        .querySelector(`[data-seat="${seat}"] .life-bar-now`)!;
    const numberOf = (seat: number) =>
      container.querySelector(`[data-seat="${seat}"] .tabular-nums`)!.textContent;

    expect([0, 1].map(numberOf)).toEqual(["15", "15"]);
    expect([2, 3].map(numberOf)).toEqual(["30", "30"]);
    expect(now(0)).toHaveStyle({ width: "50%" });
    expect(now(1)).toHaveStyle({ width: "50%" });
    expect(now(2)).toHaveStyle({ width: "100%" });
    expect(now(3)).toHaveStyle({ width: "100%" });
    // 15 of 30 is the boundary: yellow, the same tier on the bar and the number.
    expect(now(0)).toHaveClass("bg-yellow-400");
    expect(container.querySelector('[data-seat="0"] .tabular-nums')).toHaveClass("text-yellow-400");
    expect(now(2)).toHaveClass("bg-green-400");
  });

  it("shows the pale lost slice and the 2x layer above the starting total", () => {
    setGameState({
      players: buildPlayers([{ id: 0, life: 25 }, { id: 1, life: 20 }]),
      derived: { life_projections: { "0": projected("High", 20, 20, 1, 5, 5), "1": FULL_20 } },
    });

    const { container } = render(
      <>
        <LifeBar playerId={0} />
        <LifeTotal playerId={0} hideLabel />
      </>,
    );
    const bar = container.querySelector("[data-life-bar]")!;
    const over = bar.querySelector<HTMLElement>(".life-bar-over")!;

    expect(bar.querySelector(".life-bar-ghost")).toHaveStyle({ width: "100%" });
    expect(over).toHaveStyle({ width: "25%" });
    expect(over.style.backgroundColor).not.toBe("");
    expect(screen.getByText("25")).toHaveAttribute(
      "aria-label",
      "25 life, 5 above the starting total",
    );
    expect(screen.getByText("25")).toHaveAttribute(
      "title",
      "25 life, 5 above the starting total",
    );
  });

  it("shrinks the fill and the slice together below the starting total", () => {
    setGameState({
      players: buildPlayers([{ id: 0, life: 15 }, { id: 1, life: 20 }]),
      derived: { life_projections: { "0": projected("High", 20, 15), "1": FULL_20 } },
    });

    const { container } = render(<LifeBar playerId={0} />);
    const bar = container.querySelector("[data-life-bar]")!;

    expect(bar.querySelector(".life-bar-ghost")).toHaveStyle({ width: "75%" });
    expect(bar.querySelector(".life-bar-now")).toHaveStyle({ width: "75%" });
    expect(bar.querySelector(".life-bar-now")).toHaveClass("bg-green-400");
    expect(screen.queryByText("15")).toBeNull();
  });

  it("draws no bar for a seat with no life total", () => {
    setGameState({
      players: buildPlayers([
        { id: 0, life: 100 },
        { id: 1, life: 0, has_no_life_total: true },
      ]),
      // The engine omits a no-life-total seat from the projection.
      derived: { life_projections: { "0": projected("High", 100, 100) } },
    });

    const { container } = render(<LifeBar playerId={1} />);
    expect(container.querySelector("[data-life-bar]")).toBeNull();
  });

  it("draws no bar for an unbounded total", () => {
    setGameState({
      players: buildPlayers([{ id: 0, life: 20 }, { id: 1, life: 20 }]),
      derived: {
        life_magnitude: { 0: "Unbounded" },
        life_projections: { "0": { tier: "High" }, "1": FULL_20 },
      },
    });

    const { container } = render(<LifeBar playerId={0} />);
    expect(container.querySelector("[data-life-bar]")).toBeNull();
  });

  describe("life layer changes", () => {
    // The owner rule: a newly entered layer never inherits the previous
    // layer's width. Rising starts empty; falling into a lower layer starts
    // full; falling back to the starting total keeps the surplus layer's width
    // and colour so it drains.

    /** What the surplus layer looked like each time the browser was made to
     *  style it: the start of the transition that follows. */
    let measured: { width: string; transition: string; color: string }[];

    beforeEach(() => {
      measured = [];
      vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (
        this: HTMLElement,
      ) {
        if (this.classList.contains("life-bar-over")) {
          const { width, transition, backgroundColor } = this.style;
          measured.push({ width, transition, color: backgroundColor });
        }
        return 0;
      });
    });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    /** What the engine publishes for each total of 20 these rows pass through. */
    const OF_20: Record<number, LifeProjection> = {
      20: FULL_20,
      25: projected("High", 20, 20, 1, 5, 5),
      30: projected("High", 20, 20, 1, 10, 10),
      39: projected("High", 20, 20, 1, 19, 19),
      41: projected("High", 20, 20, 2, 1, 21),
      45: projected("High", 20, 20, 2, 5, 25),
    };

    function setLife(life: number) {
      act(() => {
        setGameState({
          players: buildPlayers([{ id: 0, life }, { id: 1, life: 20 }]),
          derived: { life_projections: { "0": OF_20[life], "1": FULL_20 } },
        });
      });
    }

    function parts(container: HTMLElement) {
      return {
        over: container.querySelector<HTMLElement>(".life-bar-over")!,
        under: container.querySelector<HTMLElement>(".life-bar-under")!,
      };
    }

    it("enters a higher layer empty with the completed layer already full", () => {
      setLife(39);
      const { container } = render(<LifeBar playerId={0} />);
      const twoX = parts(container).over.style.backgroundColor;
      expect(parts(container).over).toHaveStyle({ width: "95%" });

      setLife(41);
      // 39 -> 41 crosses 2x. Without the reset the 3x layer would transition
      // from 95% and flash at the new colour.
      const { over, under } = parts(container);
      expect(measured).toEqual([
        { width: "0%", transition: "none", color: over.style.backgroundColor },
      ]);
      expect(over.style.backgroundColor).not.toBe(twoX);
      expect(over.style.transition).toBe("");
      expect(over).toHaveStyle({ width: "5%" });
      expect(under).toHaveStyle({ width: "100%" });
      expect(under.style.backgroundColor).toBe(twoX);
    });

    it("enters a lower layer full and shrinks from there", () => {
      setLife(41);
      const { container } = render(<LifeBar playerId={0} />);
      const higherLayer = parts(container).over.style.backgroundColor;
      expect(parts(container).over).toHaveStyle({ width: "5%" });

      setLife(39);
      // 41 -> 39 falls back into 2x: it starts full rather than growing.
      const { over, under } = parts(container);
      expect(measured).toEqual([
        { width: "100%", transition: "none", color: over.style.backgroundColor },
      ]);
      expect(over.style.backgroundColor).not.toBe(higherLayer);
      expect(over.style.transition).toBe("");
      expect(over).toHaveStyle({ width: "95%" });
      expect(under).toHaveStyle({ width: "0%" });
    });

    it("places the start width when both layers end at the same width", () => {
      setLife(25);
      const { container } = render(<LifeBar playerId={0} />);

      setLife(45);

      expect(measured.map((sample) => sample.width)).toEqual(["0%"]);
      expect(parts(container).over).toHaveStyle({ width: "25%" });
    });

    it("lets a change within one layer transition from where it is", () => {
      setLife(25);
      const { container } = render(<LifeBar playerId={0} />);

      setLife(30);

      expect(measured).toEqual([]);
      expect(parts(container).over).toHaveStyle({ width: "50%" });
    });

    it("keeps the surplus layer's colour while it drains to the starting total", () => {
      setLife(25);
      const { container } = render(<LifeBar playerId={0} />);
      const twoX = parts(container).over.style.backgroundColor;
      expect(twoX).not.toBe("");
      expect(parts(container).over).toHaveStyle({ width: "25%" });

      setLife(20);
      // The width drains to 0; the colour must not be dropped first.
      expect(measured).toEqual([]);
      expect(parts(container).over).toHaveStyle({ width: "0%" });
      expect(parts(container).over.style.backgroundColor).toBe(twoX);
      expect(parts(container).under).toHaveStyle({ width: "0%" });

      // A later render at the same total still holds the draining colour.
      setLife(20);
      expect(parts(container).over.style.backgroundColor).toBe(twoX);
    });

    it("never transitions the completed layer, so a new layer paints over a full bar", () => {
      // happy-dom applies no stylesheet here, so the owner rule that keeps a
      // rising layer from growing in beside an empty completed layer is only
      // observable in the CSS. A width transition on `.life-bar-under` would
      // repaint 95% -> 100% at the new colour instead of starting full, which
      // none of the rendered assertions above can see.
      expect(declarationsOf(".life-bar-under").get("transition")).toBe("none");
    });
  });
});

describe("LifeBar hide threshold (Howard 2026-12-06: hide where it cannot be shown reliably)", () => {
  const originalHeight = window.innerHeight;
  const originalWidth = window.innerWidth;

  afterEach(() => {
    cleanup();
    Object.defineProperty(window, "innerHeight", { configurable: true, value: originalHeight });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: originalWidth });
  });

  function renderAtHeight(height: number, width = originalWidth) {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
    setGameState({
      players: buildPlayers([{ id: 0, life: 20 }, { id: 1, life: 20 }]),
      derived: { life_projections: { "0": FULL_20, "1": FULL_20 } },
    });
    return render(
      <>
        <LifeTotal playerId={0} size="sm" hideLabel />
        <LifeBar playerId={0} />
      </>,
    );
  }

  const phones = [[320, 844], [390, 844], [430, 932], [568, 667], [844, 667], [667, 1000]];
  for (const [width, height] of phones) {
    it(`hides the bar on a ${width}x${height} phone and keeps the number`, () => {
      const { container } = renderAtHeight(height, width);
      expect(container.querySelector("[data-life-bar]")).toBeNull();
      expect(screen.getByText("20")).toBeInTheDocument();
    });
  }

  const larger = [[744, 1133], [820, 1180], [1133, 744], [1280, 667], [1920, 1080], [3840, 2160]];
  for (const [width, height] of larger) {
    it(`draws the bar at tablet or desktop ${width}x${height}`, () => {
      const { container } = renderAtHeight(height, width);
      expect(container.querySelector("[data-life-bar]")).not.toBeNull();
    });
  }

  it("draws the bar at the first measured clean height", () => {
    const { container } = renderAtHeight(LIFE_BAR_MIN_HEIGHT);
    expect(container.querySelector("[data-life-bar]")).not.toBeNull();
  });

  it("hides the bar one pixel below it and keeps the number", () => {
    const { container } = renderAtHeight(LIFE_BAR_MIN_HEIGHT - 1);
    expect(container.querySelector("[data-life-bar]")).toBeNull();
    expect(screen.getByText("20")).toBeInTheDocument();
  });

  it("follows a resize across the threshold in both directions", () => {
    const { container } = renderAtHeight(LIFE_BAR_MIN_HEIGHT - 1);
    expect(container.querySelector("[data-life-bar]")).toBeNull();

    act(() => {
      Object.defineProperty(window, "innerHeight", { configurable: true, value: LIFE_BAR_MIN_HEIGHT });
      window.dispatchEvent(new Event("resize"));
    });
    expect(container.querySelector("[data-life-bar]")).not.toBeNull();

    act(() => {
      Object.defineProperty(window, "innerHeight", { configurable: true, value: LIFE_BAR_MIN_HEIGHT - 1 });
      window.dispatchEvent(new Event("resize"));
    });
    expect(container.querySelector("[data-life-bar]")).toBeNull();
    expect(screen.getByText("20")).toBeInTheDocument();
  });
});
