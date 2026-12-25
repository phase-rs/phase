import { act, cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import {
  BOARD_LAND_MS,
  BOARD_LAND_PRESS_MS,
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

it("presses a 4:3 art-crop resolve-permanent tile at its own size and place, completing once after the press", () => {
  // Serra Angel — {3}{W}{W}.
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { 7: 5 } } }) });
  const from = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
  const to = { x: 360, y: 445, w: 120, h: 90, angleDeg: 0 };
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation snapshot={null} mode="resolve-permanent" onComplete={onComplete} board={{
    objectId: 7, ownerId: 0, snapshotSeq: 1, from, aim: () => to,
    accepts: () => true, stillThere: () => true, endFace: null,
  }} />);
  advance(0);
  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_PEAK_MS);
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  expect(shell.style.width).toBe("120px");
  expect(shell.style.height).toBe("90px");
  const [translateX, translateY] = (/translate\(([-\d.]+)px, ([-\d.]+)px\)/.exec(shell.style.transform) ?? []).slice(1).map(Number);
  expect(translateX).toBeCloseTo(300, 6);
  expect(translateY).toBeCloseTo(400, 6);
  const [scaleX, scaleY] = (/scale\(([^,]+), ([^)]+)\)/.exec(shell.style.transform) ?? []).slice(1).map(Number);
  expect(scaleX).toBeCloseTo(1.03, 6);
  expect(scaleY).toBeCloseTo(0.95, 6);
  expect(onComplete).not.toHaveBeenCalled();
  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_MS - 1);
  expect(onComplete).not.toHaveBeenCalled();
  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_MS);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("paces a permanent landing's touchdown, press and completion by timeScale", () => {
  // Colossal Dreadmaw — {4}{G}{G}: press 1.04 / 0.93.
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { 7: 6 } } }) });
  const from = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
  const to = { ...from, x: 300, y: 200 };
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation snapshot={null} mode="resolve-permanent" timeScale={2} onComplete={onComplete} board={{
    objectId: 7, ownerId: 0, snapshotSeq: 1, from, aim: () => to,
    accepts: () => true, stillThere: () => true, endFace: null,
  }} />);
  advance(0);
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  const transform = () => {
    const translate = /translate\(([-\d.]+)px, ([-\d.]+)px\)/.exec(shell.style.transform) ?? [];
    const scale = /scale\(([^,]+), ([^)]+)\)/.exec(shell.style.transform) ?? [];
    return { x: Number(translate[1]), y: Number(translate[2]), scaleX: Number(scale[1]), scaleY: Number(scale[2]) };
  };
  // Still travelling at 280 ms: half of the 560 ms travel, so no touchdown.
  advance(BOARD_LAND_MS);
  expect(transform().x).toBeCloseTo(100 + 200 * 0.5 ** 1.6 - 63 / 2, 3);
  expect(onComplete).not.toHaveBeenCalled();
  // Reaches the destination at 560 ms; the press has not begun.
  advance(BOARD_LAND_MS * 2);
  const landed = transform();
  expect(landed.x).toBeCloseTo(300 - 63 / 2, 3);
  expect(landed.y).toBeCloseTo(200 - 88 / 2, 3);
  expect(landed.scaleX).toBeCloseTo(1, 6);
  expect(landed.scaleY).toBeCloseTo(1, 6);
  // Full press 30 ms × 2 after touchdown, against the 110 ms × 2 press.
  advance(BOARD_LAND_MS * 2 + BOARD_LAND_PRESS_PEAK_MS * 2);
  const pressed = transform();
  expect(pressed.scaleX).toBeCloseTo(1.04, 6);
  expect(pressed.scaleY).toBeCloseTo(0.93, 6);
  expect(onComplete).not.toHaveBeenCalled();
  // The press runs to 560 + 110 × 2 = 780 ms.
  advance(BOARD_LAND_MS * 2 + BOARD_LAND_PRESS_MS * 2 - 1);
  expect(onComplete).not.toHaveBeenCalled();
  advance(BOARD_LAND_MS * 2 + BOARD_LAND_PRESS_MS * 2);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("fades a resolving spell to 0.7 scale with no press and completes once at its duration", () => {
  const from = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
  const to = { x: 300, y: 200, w: 63, h: 88, angleDeg: 0 };
  const onComplete = vi.fn();
  const { advance } = frames();
  const duration = boardFlightMs("resolve-spell");
  render(<CastArcAnimation snapshot={null} mode="resolve-spell" onComplete={onComplete} board={{
    objectId: 7, ownerId: 0, snapshotSeq: 1, from, aim: () => to,
    accepts: () => true, stillThere: () => true, endFace: null,
  }} />);
  advance(0);
  advance(duration / 2);
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-spell"]')!;
  expect(shell.style.width).toBe("63px");
  expect(shell.style.height).toBe("88px");
  expect(shell.style.opacity).toBe("0.5");
  const [scaleX, scaleY] = (/scale\(([^,]+), ([^)]+)\)/.exec(shell.style.transform) ?? []).slice(1).map(Number);
  expect(scaleX).toBeCloseTo(0.85, 6);
  expect(scaleY).toBeCloseTo(0.85, 6);
  expect(onComplete).not.toHaveBeenCalled();
  advance(duration - 1);
  expect(onComplete).not.toHaveBeenCalled();
  advance(duration);
  expect(onComplete).toHaveBeenCalledTimes(1);
});
