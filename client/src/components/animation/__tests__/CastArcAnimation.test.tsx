import { act, cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import {
  BOARD_CAST_MS,
  BOARD_LAND_MS,
  BOARD_LAND_PRESS_PEAK_MS,
  boardFlightMs,
} from "../../../animation/boardMotion.ts";
import type { BoardArcRequest } from "../../../animation/presenters/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { CastArcAnimation } from "../CastArcAnimation.tsx";

vi.mock("../../card/CardBackFallback.tsx", () => ({ CardBackFallback: () => <span>Card back</span> }));
vi.mock("../ResolvedAnimationImage.tsx", () => ({ ResolvedAnimationImage: () => <span>Card face</span> }));

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
});

function frames() {
  let pending: FrameRequestCallback | undefined;
  vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
    pending = callback;
    return 1;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => { pending = undefined; });
  vi.spyOn(performance, "now").mockReturnValue(0);
  return { advance: (now: number) => act(() => { pending?.(now); }) };
}

it("clips and turns a Classic return into an opponent's hand row like a draw", () => {
  const { advance } = frames();
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.hasAttribute("data-player-hud")) return new DOMRect(100, 20, 200, 60);
    if (this.hasAttribute("data-opponent-hand-clip")) return new DOMRect(0, 500, 400, 40);
    return new DOMRect(0, 0, 0, 0);
  });
  const from = { x: 40, y: 270, w: 63, h: 88, angleDeg: 0 };
  const to = { x: 250, y: 200, w: 63, h: 88, angleDeg: 180 };
  const board: BoardArcRequest = {
    objectId: 7, ownerId: 1, snapshotSeq: 1, from, aim: () => to,
    accepts: () => true, stillThere: () => true, endFace: null, opponentRow: true,
  };
  render(<>
    <div data-player-hud="1" />
    <div data-opponent-hand-clip="1" />
    <CastArcAnimation snapshot={null} mode="stack-transfer" board={board} onComplete={vi.fn()} />
  </>);

  advance(0);
  const shell = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
  const plateLayer = shell.parentElement!;
  const stripLayer = plateLayer.parentElement!;
  // Lightning Bolt, returned to its owner's hand by Remand, passes under that
  // seat's life plate and turns as the resting card back already does.
  expect(plateLayer.style.clipPath).toContain("100px 20px");
  expect(plateLayer.style.clipPath).toContain("300px 80px");
  const [arrival, departure] = Array.from((shell.firstElementChild as HTMLElement).children) as HTMLElement[];
  // The stack face departs upright; the arriving back is the one that turns.
  expect(departure.style.transform).toBe("");
  expect(arrival.style.transform).toBe("rotate(180deg)");

  advance(260);
  expect(stripLayer.style.clipPath).toBe(
    `inset(500px ${window.innerWidth - 400}px ${window.innerHeight - 540}px 0px)`,
  );
});

it("leaves a bottom-hand return unturned and unclipped", () => {
  const { advance } = frames();
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 20, 200, 60));
  const from = { x: 40, y: 270, w: 63, h: 88, angleDeg: 0 };
  const to = { x: 250, y: 200, w: 63, h: 88, angleDeg: 0 };
  render(<>
    <div data-player-hud="0" />
    <div data-opponent-hand-clip="0" />
    <CastArcAnimation snapshot={null} mode="stack-transfer" onComplete={vi.fn()} board={{
      objectId: 7, ownerId: 0, snapshotSeq: 1, from, aim: () => to,
      accepts: () => true, stillThere: () => true, endFace: null,
    }} />
  </>);
  advance(0);
  advance(260);
  const shell = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
  expect(shell.parentElement!.style.clipPath).toBe("");
  expect(shell.parentElement!.parentElement!.style.clipPath).toBe("");
  expect((shell.firstElementChild as HTMLElement).style.transform).toBe("");
});

it("lands a permanent on t^1.6 with its mana value's press; a cast and a spell fade stay on the smoothstep", () => {
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { 7: 6 } } }) });
  const from = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
  const to = { ...from, x: 300, y: 200 };
  const request = (): BoardArcRequest => ({
    objectId: 7, ownerId: 0, snapshotSeq: 1, from, aim: () => to,
    accepts: () => true, stillThere: () => true, endFace: null,
  });
  const { advance } = frames();
  const shell = (mode: string) => document.querySelector<HTMLElement>(`[data-board-card-flight="${mode}"]`)!;
  const translateX = (el: HTMLElement) => Number(/translate\(([-\d.]+)px/.exec(el.style.transform)?.[1]);
  const scale = (el: HTMLElement) => (/scale\(([^)]+)\)/.exec(el.style.transform)?.[1] ?? "").split(", ").map(Number);

  render(<CastArcAnimation snapshot={null} mode="resolve-permanent" board={request()} onComplete={vi.fn()} />);
  advance(0);
  advance(BOARD_LAND_MS / 2);
  expect(translateX(shell("resolve-permanent"))).toBeCloseTo(100 + 200 * 0.5 ** 1.6 - 63 / 2, 3);
  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_PEAK_MS);
  const [pressX, pressY] = scale(shell("resolve-permanent"));
  expect(pressX).toBeCloseTo(1.04, 6);
  expect(pressY).toBeCloseTo(0.93, 6);
  cleanup();

  // One quarter of the way: smoothstep progress is 0.15625, not a linear 0.25.
  render(<CastArcAnimation snapshot={null} mode="cast" board={request()} onComplete={vi.fn()} />);
  advance(0);
  advance(boardFlightMs("cast") / 4);
  expect(translateX(shell("cast"))).toBeCloseTo(100 + 200 * 0.15625 - 63 / 2, 3);
  cleanup();

  render(<CastArcAnimation snapshot={null} mode="resolve-spell" board={request()} onComplete={vi.fn()} />);
  advance(0);
  advance(boardFlightMs("resolve-spell") / 4);
  expect(translateX(shell("resolve-spell"))).toBeCloseTo(100 + 200 * 0.15625 - 63 / 2, 3);
  expect(shell("resolve-spell").style.opacity).toBe("0.84375");
});
