import { act, cleanup, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";

import type { BoardArcRequest } from "../../../animation/presenters/types.ts";
import { CastArcAnimation } from "../CastArcAnimation.tsx";

vi.mock("../../card/CardBackFallback.tsx", () => ({ CardBackFallback: () => <span>Card back</span> }));
vi.mock("../ResolvedAnimationImage.tsx", () => ({ ResolvedAnimationImage: ({ size, fallback }: { size: string; fallback: ReactNode }) => <span data-size={size}>Card face<img alt="" /><span data-testid="fallback">{fallback}</span></span> }));

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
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
