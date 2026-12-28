import { act, cleanup, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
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
vi.mock("../ResolvedAnimationImage.tsx", () => ({ ResolvedAnimationImage: ({ size, fallback }: { size: string; fallback: ReactNode }) => <span data-size={size}>Card face<img alt="" /><span data-testid="fallback">{fallback}</span></span> }));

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
  advance(0);
  advance(boardFlightMs("cast") / 4);
  expect(translateX(shell("cast"))).toBeCloseTo(100 + 200 * 0.15625 - 63 / 2, 3);
  cleanup();

  render(<CastArcAnimation snapshot={null} mode="resolve-spell" board={request()} onComplete={vi.fn()} />);
  advance(0);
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
  // The landing is painted, and stays for a frame before the card goes.
  expect(onComplete).not.toHaveBeenCalled();
  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_MS + 16);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("Classic closes on the front by the first 30 Hz press frame, samples its art, keeps the six-mana press, and releases on schedule", () => {
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { 7: 6 } } }) });
  const { advance } = frames();
  const tick = 1000 / 30;
  const pace = 5 * tick / (BOARD_LAND_MS + BOARD_LAND_PRESS_PEAK_MS);
  const from = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
  const to = { x: 360, y: 445, w: 120, h: 90, angleDeg: 0 };
  const art = { ...to, y: to.y + 5, w: 100, h: 56 };
  const onComplete = vi.fn();
  const face = { objectId: 7, cardName: "Colossal Dreadmaw", faceIndex: 0, isToken: false };
  let tilePresent = true;
  render(<CastArcAnimation snapshot={null} mode="resolve-permanent" timeScale={pace} onComplete={onComplete} board={{
    objectId: 7, snapshotSeq: 1, from, aim: () => tilePresent ? to : null,
    accepts: () => true, stillThere: () => true, endFace: face, waitForAim: () => true,
    artAim: (image) => image ? { pose: art, imageAspect: 1.37 } : null,
  }} />);
  const shell = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
  const image = shell.querySelector("img")!;
  Object.defineProperties(image, { naturalWidth: { value: 488 }, naturalHeight: { value: 680 } });
  advance(0);
  advance(0);
  advance(tick);
  advance(2 * tick);
  expect(screen.getByText("Card back").closest<HTMLElement>("div")?.style.visibility).toBe("inherit");
  expect(shell.style.clipPath).toBe("");
  advance(3 * tick);
  expect(shell.style.clipPath).toBe("");
  advance(4 * tick);
  const travelInset = parseFloat(shell.style.clipPath.slice("inset(".length));
  expect(travelInset).toBeGreaterThan(0);
  expect(travelInset / parseFloat(shell.style.height)).toBeLessThan(22 / to.h);
  advance(5 * tick); // First press paint, at peak pressure.
  const clip = /^inset\((.*)\)$/.exec(shell.style.clipPath)![1].split(" ").map(parseFloat);
  const scale = /scale\(([^,]+), ([^)]+)\)/.exec(shell.style.transform)!;
  expect((parseFloat(shell.style.width) - clip[1] - clip[3]) * Number(scale[1])).toBeCloseTo(art.w * 1.04, 5);
  expect((parseFloat(shell.style.height) - clip[0] - clip[2]) * Number(scale[2])).toBeCloseTo(art.h * 0.93, 5);
  expect(image.style.objectFit).toBe("fill");
  const picture = image.closest<HTMLElement>("[data-size]")!.parentElement!;
  const uvW = 0.8402, uvH = 0.4402 * 1.37 / (art.w / art.h);
  expect(parseFloat(picture.style.width)).toBeCloseTo(art.w / uvW, 5);
  expect(parseFloat(picture.style.height)).toBeCloseTo(art.h / uvH, 5);
  expect(parseFloat(picture.style.left)).toBeCloseTo(10 - (0.5 - uvW / 2) * art.w / uvW, 5);
  expect(parseFloat(picture.style.top)).toBeCloseTo(22 - (0.3348 - uvH / 2) * art.h / uvH, 5);
  advance(6 * tick); // The last painted frame before the release threshold.
  expect(shell.style.clipPath).toBe("inset(22px 10px 12px 10px)");
  expect(onComplete).not.toHaveBeenCalled();
  tilePresent = false;
  advance(7 * tick);
  expect(shell.style.clipPath).toBe("");
  expect(image.style.objectFit).toBe("cover");
  expect(onComplete).not.toHaveBeenCalled();
  advance(8 * tick); // Classic's existing self-timed handoff frame.
  expect(onComplete).toHaveBeenCalledOnce();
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
  // The landing is painted, and stays for a frame before the card goes.
  expect(onComplete).not.toHaveBeenCalled();
  advance(BOARD_LAND_MS * 2 + BOARD_LAND_PRESS_MS * 2 + 16);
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
  // The landing is painted, and stays for a frame before the card goes.
  expect(onComplete).not.toHaveBeenCalled();
  advance(duration + 16);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it.each([
  ["art_crop", undefined],
  [undefined, undefined],
  ["art_crop", "normal"],
] as const)("shows both faces in the picture its request asks for (%s, arrival %s)", (imageSize, arrivalImageSize) => {
  const { advance } = frames();
  const from = { x: 40, y: 270, w: 90, h: 64, angleDeg: 0 };
  const face = {} as NonNullable<BoardArcRequest["endFace"]>;
  render(<CastArcAnimation snapshot={face} mode="activation-copy" onComplete={vi.fn()} board={{
    objectId: 7, snapshotSeq: 1, from, aim: () => ({ ...from, x: 250 }), accepts: () => true, stillThere: () => true, endFace: face,
    imageSize, arrivalImageSize,
  }} />);
  advance(0);
  const [arrival, departure] = Array.from(
    document.querySelector<HTMLElement>("[data-board-card-flight]")!.firstElementChild!.children,
  ) as HTMLElement[];
  expect(arrival.querySelector<HTMLElement>("[data-size]")!.dataset.size).toBe(arrivalImageSize ?? imageSize ?? "normal");
  expect(departure.querySelector<HTMLElement>("[data-size]")!.dataset.size).toBe(imageSize ?? "normal");
});

it.each([
  ["the back for a face-down marker", { cardName: "", faceDownMarker: true }, "Card back"],
  ["the name for a face-up card", { cardName: "Shivan Dragon" }, "Shivan Dragon"],
  // A copy of a disguised spell is face up and has no name.
  ["a face-up tile for a card with no name", { cardName: "" }, ""],
] as const)("without a picture shows %s", (_, look, shown) => {
  const { advance } = frames();
  const from = { x: 40, y: 270, w: 90, h: 64, angleDeg: 0 };
  const face = { objectId: 7, faceIndex: 0, isToken: false, ...look };
  render(<CastArcAnimation snapshot={face} mode="activation-copy" onComplete={vi.fn()} board={{
    objectId: 7, snapshotSeq: 1, from, aim: () => ({ ...from, x: 250 }), accepts: () => true, stillThere: () => true, endFace: face,
  }} />);
  advance(0);
  expect(screen.getAllByTestId("fallback").map((el) => el.textContent)).toEqual([shown, shown]);
});

it("holds an activation copy at its permanent until the entry shows, and gives up when it never does", () => {
  const { advance } = frames();
  const from = { x: 40, y: 270, w: 90, h: 64, angleDeg: 0 };
  const onComplete = vi.fn();
  render(<CastArcAnimation snapshot={null} mode="activation-copy" onComplete={onComplete} board={{
    objectId: 7, snapshotSeq: 1, from, aim: () => null, waitForAim: () => performance.now() < 1_500,
    accepts: () => true, stillThere: () => true, endFace: null,
  }} />);
  advance(0);
  vi.mocked(performance.now).mockReturnValue(1_400);
  advance(1_400);
  expect(onComplete).not.toHaveBeenCalled();
  // While it waits it is drawn where its permanent is.
  const waiting = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
  expect(waiting.style.visibility).toBe("visible");
  expect(waiting.style.transform).toContain("translate(-5px, 238px)");
  vi.mocked(performance.now).mockReturnValue(1_600);
  advance(1_600);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("rests a landed copy on its entry until the entry can take over", () => {
  const { advance } = frames();
  const from = { x: 40, y: 270, w: 90, h: 64, angleDeg: 0 };
  const onComplete = vi.fn();
  let holding = true;
  render(<CastArcAnimation snapshot={null} mode="activation-copy" onComplete={onComplete} board={{
    objectId: 7, snapshotSeq: 1, from, aim: () => ({ x: 250, y: 100, w: 90, h: 125, angleDeg: 0 }), holdLanding: () => holding,
    accepts: () => true, stillThere: () => true, endFace: null,
  }} />);
  advance(0);
  advance(0);
  advance(400);
  expect(onComplete).not.toHaveBeenCalled();
  expect(document.querySelector<HTMLElement>("[data-board-card-flight]")!.style.transform).toContain("translate(205px, 37.5px)");
  holding = false;
  advance(416);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("keeps the departure face past the midpoint until the arrival picture decodes, then crosses over while holding", async () => {
  const { advance } = frames();
  const from = { x: 40, y: 270, w: 90, h: 64, angleDeg: 0 };
  const face = { objectId: 7, cardName: "Shivan Dragon", faceIndex: 0, isToken: false };
  let holding = true;
  const onComplete = vi.fn();
  render(<CastArcAnimation snapshot={face} mode="activation-copy" onComplete={onComplete} board={{
    objectId: 7, snapshotSeq: 1, from, aim: () => ({ x: 250, y: 100, w: 90, h: 125, angleDeg: 0 }),
    holdLanding: () => holding, accepts: () => true, stillThere: () => true, endFace: face,
    imageSize: "art_crop", arrivalImageSize: "normal",
  }} />);
  const [arrival, departure] = Array.from(
    document.querySelector<HTMLElement>("[data-board-card-flight]")!.firstElementChild!.children,
  ) as HTMLElement[];
  const picture = arrival.querySelector("img")!;
  let loaded = false;
  Object.defineProperties(picture, {
    complete: { configurable: true, get: () => loaded },
    naturalWidth: { configurable: true, get: () => (loaded ? 488 : 0) },
  });
  picture.decode = vi.fn(() => Promise.resolve());

  advance(0);
  advance(0);
  advance(200);
  // Past the midpoint, the board's crop is still the only picture to show.
  expect(arrival.style.visibility).toBe("hidden");
  expect(departure.style.visibility).toBe("inherit");
  advance(264);
  expect(onComplete).not.toHaveBeenCalled();
  expect(arrival.style.visibility).toBe("hidden");
  expect(departure.style.visibility).toBe("inherit");

  loaded = true;
  advance(280);
  // Loaded is not decoded yet: this frame still shows the departure face.
  expect(arrival.style.visibility).toBe("hidden");
  expect(departure.style.visibility).toBe("inherit");
  await Promise.resolve();
  await Promise.resolve();
  advance(296);
  // The arriving picture comes in under the leaving one, which fades.
  expect(arrival.style.visibility).toBe("inherit");
  expect(departure.style.visibility).toBe("inherit");
  advance(348);
  expect(Number(departure.style.opacity)).toBeGreaterThan(0);
  expect(Number(departure.style.opacity)).toBeLessThan(1);
  advance(420);
  expect(departure.style.visibility).toBe("hidden");
  expect(onComplete).not.toHaveBeenCalled();

  holding = false;
  advance(440);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("shows a flight at its origin after a long first frame, and counts its time from there", () => {
  const { advance } = frames();
  const from = { x: 40, y: 270, w: 90, h: 64, angleDeg: 0 };
  const onComplete = vi.fn();
  render(<CastArcAnimation snapshot={null} mode="activation-copy" onComplete={onComplete} board={{
    objectId: 7, snapshotSeq: 1, from, aim: () => ({ ...from, x: 250 }), accepts: () => true, stillThere: () => true, endFace: null,
  }} />);
  const node = () => document.querySelector<HTMLElement>("[data-board-card-flight]")!;
  advance(0);
  // The frame that painted it took 200 ms to reach the screen.
  advance(200);
  expect(node().style.transform).toContain("translate(-5px, 238px)");
  advance(232);
  expect(node().style.transform).not.toContain("translate(-5px, 238px)");
  advance(463);
  expect(onComplete).not.toHaveBeenCalled();
  advance(464);
  // The landing is painted, and stays for a frame before the card goes.
  expect(node().style.transform).toContain("translate(205px, 238px)");
  expect(onComplete).not.toHaveBeenCalled();
  advance(480);
  expect(onComplete).toHaveBeenCalledTimes(1);
});
