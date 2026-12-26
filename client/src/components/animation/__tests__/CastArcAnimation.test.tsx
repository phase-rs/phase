import { act, cleanup, render } from "@testing-library/react";
import { flushSync } from "react-dom";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import {
  BOARD_LAND_MS,
  BOARD_LAND_PRESS_MS,
  BOARD_LAND_PRESS_PEAK_MS,
  boardFlightMs,
} from "../../../animation/boardMotion.ts";
import { GROW_LATE_LOOK_MS, GROW_READY_MAX_MS } from "../../../animation/growMotion.ts";
import { GrowDeparture } from "../../../animation/growDeparture.ts";
import type { BoardArcRequest } from "../../../animation/presenters/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { CastArcAnimation } from "../CastArcAnimation.tsx";
import type { GrowPaint, GrowTile } from "../cardVfx/growTile.ts";
import type * as FlightStyleModule from "../flightStyle.ts";

vi.mock("../../card/CardBackFallback.tsx", () => ({ CardBackFallback: () => <span>Card back</span> }));
vi.mock("../ResolvedAnimationImage.tsx", () => ({
  ResolvedAnimationImage: ({ snapshot }: { snapshot: { cardName: string } | null }) => (
    snapshot
      ? (
        <img
          src={`https://cards.scryfall.io/normal/front/8/f/${snapshot.cardName.replace(/[^a-z0-9]/gi, "")}.jpg?1783905591`}
          alt=""
        />
      )
      : <span>Card face</span>
  ),
}));

const growMock = vi.hoisted(() => ({
  create: vi.fn<(id: number, face: HTMLImageElement, zIndex: number) => GrowTile | null>(),
}));
vi.mock("../cardVfx/growTile.ts", () => ({ createGrowTile: growMock.create }));

const flightStyleTrace = vi.hoisted(() => ({
  record: null as ((element: HTMLElement, property: string) => void) | null,
}));
vi.mock("../flightStyle.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof FlightStyleModule>();
  return {
    ...actual,
    setFlightStyle(element: HTMLElement, property: Parameters<typeof actual.setFlightStyle>[1], value: string) {
      const before = element.style[property];
      actual.setFlightStyle(element, property, value);
      if (element.style[property] !== before) flightStyleTrace.record?.(element, property);
    },
  };
});

const SNAPSHOT = { objectId: 7, cardName: "Llanowar Elves", faceIndex: 0, isToken: false };
const FROM = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
const TO = { x: 360, y: 445, w: 120, h: 90, angleDeg: 0 };

type PollResult = "wait" | "grow" | "today";
type PaintResult = "drawn" | "card" | "stale";

function makeGrowTile(initial: PollResult = "grow") {
  let pollResult: PollResult = initial;
  let paintResult: PaintResult = "card";
  const poll = vi.fn<() => PollResult>(() => pollResult);
  const paint = vi.fn<(pose: GrowPaint) => PaintResult>(() => paintResult);
  const preparePaint = vi.fn((pose: GrowPaint) => () => paint(pose));
  const finish = vi.fn<() => void>();
  const dispose = vi.fn<() => void>();
  const tile: GrowTile = { poll, paint, preparePaint, finish, dispose };
  return {
    tile,
    poll,
    paint,
    preparePaint,
    finish,
    dispose,
    setPoll(next: PollResult) {
      pollResult = next;
    },
    setPaintResult(next: PaintResult) {
      paintResult = next;
    },
  };
}

function loadedFace(root?: ParentNode): HTMLImageElement {
  const img = root
    ? root.querySelector<HTMLImageElement>("img")
    : document.querySelector<HTMLImageElement>("[data-board-card-flight] img");
  if (!img) throw new Error("expected the departure face image");
  Object.defineProperty(img, "complete", { configurable: true, value: true });
  Object.defineProperty(img, "naturalWidth", { configurable: true, value: 100 });
  return img;
}

function growBoard(
  timing?: BoardArcRequest["timing"],
  endFace: BoardArcRequest["endFace"] = null,
): BoardArcRequest {
  return {
    objectId: 7, ownerId: 0, snapshotSeq: 1, from: FROM, aim: () => TO,
    accepts: () => true, stillThere: () => true, endFace, timing,
  };
}

beforeEach(() => {
  growMock.create.mockReset();
});

afterEach(() => {
  flightStyleTrace.record = null;
  cleanup();
  document.body.replaceChildren();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
});

function frames() {
  let nextId = 0;
  const pending = new Map<number, FrameRequestCallback>();
  vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
    pending.set(++nextId, callback);
    return nextId;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => { pending.delete(id); });
  vi.spyOn(performance, "now").mockReturnValue(0);
  return {
    advance: (now: number) => act(() => {
      for (const id of [...pending.keys()]) {
        const callback = pending.get(id);
        pending.delete(id);
        callback?.(now);
      }
    }),
  };
}

it.each([2, 4])("reads all %i Classic destinations and grow tiles before painting any flight", (count) => {
  const { advance } = frames();
  const order: string[] = [];
  const flights = Array.from({ length: count }, (_, index) => {
    const fake = makeGrowTile();
    fake.preparePaint.mockImplementation((pose) => {
      order.push(`grow-read ${index}`);
      return () => fake.paint(pose);
    });
    fake.paint.mockImplementation(() => {
      order.push(`grow-write ${index}`);
      return "drawn";
    });
    const board = {
      ...growBoard(),
      objectId: index + 7,
      ownerId: index,
      opponentRow: true,
      aim: () => {
        order.push(`aim ${index}`);
        return TO;
      },
    };
    growMock.create.mockImplementationOnce(() => fake.tile);
    return { board, fake };
  });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.dataset.playerHud !== undefined) order.push(`hud ${this.dataset.playerHud}`);
    if (this.dataset.opponentHandClip !== undefined) order.push(`strip ${this.dataset.opponentHandClip}`);
    return new DOMRect(10, 20, 30, 40);
  });
  render(<>{flights.map(({ board }) => (
    <div key={board.objectId} data-player-hud={board.ownerId}>
      <div data-opponent-hand-clip={board.ownerId} />
      <CastArcAnimation snapshot={SNAPSHOT} mode="resolve-permanent" board={board} onComplete={vi.fn()} />
    </div>
  ))}</>);
  const shells = Array.from(document.querySelectorAll<HTMLElement>("[data-board-card-flight]"));
  expect(shells).toHaveLength(count);
  flightStyleTrace.record = (element, property) => {
    const shell = element.closest<HTMLElement>("[data-board-card-flight]")
      ?? element.querySelector<HTMLElement>("[data-board-card-flight]");
    if (!shell) return;
    const index = shells.indexOf(shell);
    if (index < 0) return;
    let label: string | undefined;
    if (shell === element) {
      if (property === "width" || property === "height" || property === "transform") label = `shell-${property}`;
    } else if (property === "clipPath") {
      if (element.firstElementChild === shell) label = "plate-clip";
      else if (element.firstElementChild?.firstElementChild === shell) label = "strip-clip";
    } else if (property === "visibility" && element.parentElement === shell.firstElementChild) {
      label = element === shell.firstElementChild?.firstElementChild ? "arrival-visibility" : "departure-visibility";
    }
    if (label) order.push(`${label} ${index}`);
  };
  shells.forEach((shell) => loadedFace(shell));

  advance(100);
  expect(order).toEqual([
    ...flights.flatMap((_, index) => [`aim ${index}`, `grow-read ${index}`, `hud ${index}`]),
    ...flights.flatMap((_, index) => [
      `grow-write ${index}`, `shell-width ${index}`, `shell-height ${index}`, `shell-transform ${index}`,
      `plate-clip ${index}`, `departure-visibility ${index}`,
    ]),
  ]);
  order.length = 0;
  advance(100 + BOARD_LAND_MS / 2);
  expect(order).toEqual([
    ...flights.flatMap((_, index) => [`aim ${index}`, `grow-read ${index}`, `hud ${index}`]),
    ...flights.flatMap((_, index) => [
      `grow-write ${index}`, `shell-width ${index}`, `shell-height ${index}`, `shell-transform ${index}`,
      `plate-clip ${index}`, `arrival-visibility ${index}`, `departure-visibility ${index}`,
    ]),
  ]);
  for (const { fake } of flights) expect(fake.paint.mock.lastCall?.[0].t).toBe(0.5);

  order.length = 0;
  advance(100 + BOARD_LAND_MS * 0.8);
  expect(order).toEqual([
    ...flights.flatMap((_, index) => [`aim ${index}`, `grow-read ${index}`, `hud ${index}`, `strip ${index}`]),
    ...flights.flatMap((_, index) => [
      `grow-write ${index}`, `shell-width ${index}`, `shell-height ${index}`, `shell-transform ${index}`,
      `strip-clip ${index}`,
    ]),
  ]);
});

it.each(["deadline", "ready", "aborted"] as const)("decides four Classic departures together (%s)", (outcome) => {
  const { advance } = frames();
  const due = 100;
  const departure = new GrowDeparture(due);
  const flights = Array.from({ length: 4 }, (_, index) => {
    const controller = new AbortController();
    const fake = makeGrowTile(index === 3 ? "wait" : "grow");
    const board = {
      ...growBoard({ leaveAtMs: due }),
      objectId: SNAPSHOT.objectId + index,
      signal: controller.signal,
      growMember: departure.join(controller.signal),
    };
    return { board, fake, controller };
  });
  growMock.create.mockImplementation((id) => flights[id - SNAPSHOT.objectId].fake.tile);
  render(<>{flights.map(({ board }) => (
    <CastArcAnimation key={board.objectId} snapshot={SNAPSHOT} mode="resolve-permanent" board={board} onComplete={vi.fn()} />
  ))}</>);
  const shells = Array.from(document.querySelectorAll<HTMLElement>("[data-board-card-flight]"));
  shells.forEach((shell) => loadedFace(shell));
  advance(due);
  for (const { fake } of flights) expect(fake.paint).not.toHaveBeenCalled();

  if (outcome === "deadline") {
    advance(due + GROW_READY_MAX_MS - 1);
    for (const { fake } of flights) expect(fake.dispose).not.toHaveBeenCalled();
    advance(due + GROW_READY_MAX_MS);
    for (const { fake } of flights) expect(fake.dispose).toHaveBeenCalledTimes(1);
    flights[3].fake.setPoll("grow");
    advance(due + GROW_READY_MAX_MS + 16);
    for (const { fake } of flights) expect(fake.paint).not.toHaveBeenCalled();
    for (const shell of shells) expect(shell.style.visibility).toBe("visible");
    return;
  }
  if (outcome === "aborted") flights[3].controller.abort();
  else flights[3].fake.setPoll("grow");
  advance(due + 16);
  for (const { fake } of flights.slice(0, 3)) expect(fake.paint.mock.lastCall?.[0].t).toBe(0);
  if (outcome === "aborted") {
    expect(flights[3].fake.paint).not.toHaveBeenCalled();
    expect(flights[3].fake.dispose).toHaveBeenCalledTimes(1);
  } else {
    expect(flights[3].fake.paint.mock.lastCall?.[0].t).toBe(0);
  }
});

it("keeps the first picture deadline when a surviving flight hands off to Classic", () => {
  const { advance } = frames();
  const due = 100;
  const firstLook = due + GROW_READY_MAX_MS + 30;
  const deadline = firstLook + GROW_READY_MAX_MS;
  const departure = new GrowDeparture(due);
  const signal = new AbortController().signal;
  const growMember = departure.join(signal);
  const peer = new AbortController();
  departure.join(peer.signal).watch(() => "grow");
  const stopWebGlWatch = growMember.watch(() => "wait");
  expect(growMember.decide(firstLook)).toBe("wait");

  peer.abort();
  stopWebGlWatch();
  const tile = makeGrowTile("wait");
  growMock.create.mockReturnValue(tile.tile);
  const board = { ...growBoard({ leaveAtMs: due }), signal, growMember };
  render(<CastArcAnimation snapshot={SNAPSHOT} mode="resolve-permanent" board={board} onComplete={vi.fn()} />);
  loadedFace();
  advance(firstLook + 16);
  expect(growMock.create).toHaveBeenCalled();
  advance(deadline - 1);
  expect(tile.dispose).not.toHaveBeenCalled();
  advance(deadline);
  expect(tile.dispose).toHaveBeenCalledTimes(1);
  expect(tile.paint).not.toHaveBeenCalled();
});

it("skips a Classic flight's prepared paint if another completion aborts it", () => {
  const { advance } = frames();
  const controller = new AbortController();
  const complete = vi.fn();
  const finishFirst = vi.fn(() => controller.abort());
  render(<>
    <CastArcAnimation snapshot={null} mode="cast" board={growBoard()} onComplete={finishFirst} />
    <CastArcAnimation snapshot={null} mode="cast" board={{ ...growBoard(), signal: controller.signal }} onComplete={complete} />
  </>);
  advance(0);
  const [, second] = document.querySelectorAll<HTMLElement>("[data-board-card-flight]");
  const transform = second.style.transform;
  advance(boardFlightMs("cast"));
  expect(second.style.transform).toBe(transform);
  expect(finishFirst).toHaveBeenCalledTimes(1);
  expect(complete).toHaveBeenCalledTimes(1);
});

it("discards prepared grow work when another flight unmounts its owner", () => {
  const { advance } = frames();
  const fake = makeGrowTile();
  growMock.create.mockReturnValue(fake.tile);
  const firstBoard = { ...growBoard(), timing: { leaveAtMs: -boardFlightMs("cast"), startedAtMs: -boardFlightMs("cast") } };
  render(<CastArcAnimation snapshot={null} mode="cast" board={firstBoard}
    onComplete={() => flushSync(() => second.unmount())} />);
  const second = render(<CastArcAnimation snapshot={SNAPSHOT} mode="resolve-permanent" board={growBoard()} onComplete={vi.fn()} />);
  loadedFace();
  advance(0);
  expect(fake.preparePaint).toHaveBeenCalledTimes(1);
  expect(fake.paint).not.toHaveBeenCalled();
  expect(fake.dispose).toHaveBeenCalledTimes(1);
});

it("writes movement without assigning unchanged Classic flight styles", () => {
  const { advance } = frames();
  render(<CastArcAnimation snapshot={null} mode="cast" board={{ ...growBoard(), aim: () => ({ ...FROM, x: TO.x }) }} onComplete={vi.fn()} />);
  advance(0);
  const node = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
  // Spying on a style property cannot be undone in this DOM; watch the whole object.
  const writes: string[] = [];
  const style = node.style;
  Object.defineProperty(node, "style", {
    configurable: true,
    value: new Proxy(style, {
      get: (target, property) => Reflect.get(target, property, target),
      set: (target, property, value) => {
        writes.push(String(property));
        return Reflect.set(target, property, value, target);
      },
    }),
  });
  advance(boardFlightMs("cast") / 4);
  expect(writes).toEqual(["transform"]);
  // Same timestamp again: nothing moved, so no style may be touched at all.
  writes.length = 0;
  advance(boardFlightMs("cast") / 4);
  expect(writes).toEqual([]);
});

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

it("grows a resolve-permanent Classic card into its tile and finishes before completing", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const order: string[] = [];
  fake.finish.mockImplementation(() => order.push("finish"));
  const onComplete = vi.fn(() => order.push("complete"));
  const { advance } = frames();
  const signal = new AbortController().signal;
  const board = { ...growBoard(), signal, growMember: new GrowDeparture(0).join(signal) };
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={onComplete} board={board}
  />);
  const face = loadedFace();
  advance(0);
  expect(growMock.create).toHaveBeenCalledWith(7, face, 45);
  expect(fake.paint).toHaveBeenCalledTimes(1);
  expect(fake.paint.mock.calls[0][0]).toMatchObject({
    x: FROM.x, y: FROM.y, angleDeg: 0, flip: 0, t: 0, progress: 0, from: FROM, toWidth: TO.w,
  });
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  expect(shell.style.opacity).toBe("0");

  fake.setPaintResult("card");
  advance(16);
  expect(shell.style.visibility).toBe("visible");

  fake.setPaintResult("drawn");
  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_MS);
  expect(order).toEqual(["finish", "complete"]);
  expect(fake.finish).toHaveBeenCalledTimes(1);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it.each(["cast", "resolve-spell", "stack-transfer"] as const)(
  "does not grow a Classic %s flight",
  (mode) => {
    const onComplete = vi.fn();
    const { advance } = frames();
    render(<CastArcAnimation snapshot={SNAPSHOT} mode={mode} onComplete={onComplete} board={growBoard()} />);
    loadedFace();
    advance(0);
    expect(growMock.create).not.toHaveBeenCalled();
    advance(boardFlightMs(mode));
    expect(onComplete).toHaveBeenCalledTimes(1);
  },
);

it("completes at once when the grow tile goes stale", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("stale");
  growMock.create.mockReturnValue(fake.tile);
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={onComplete} board={growBoard()}
  />);
  loadedFace();
  advance(0);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.finish).not.toHaveBeenCalled();
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("disposes the grow tile on unmount", () => {
  const fake = makeGrowTile("grow");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  const view = render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()} board={growBoard()}
  />);
  loadedFace();
  advance(0);
  expect(fake.dispose).not.toHaveBeenCalled();
  view.unmount();
  expect(fake.dispose).toHaveBeenCalledTimes(1);
});

it("counts the hold from the first frame that looks, not from a missed leave time", () => {
  const fake = makeGrowTile("wait");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()} board={growBoard({ leaveAtMs: 1000 })}
  />);
  loadedFace();
  advance(0);
  const late = 1000 + GROW_READY_MAX_MS + 30;
  advance(late);
  expect(fake.dispose).not.toHaveBeenCalled();
  fake.setPoll("grow");
  advance(late + 16);
  advance(late + 32);
  expect(fake.paint).toHaveBeenCalled();
  expect(fake.dispose).not.toHaveBeenCalled();
});

it("holds only GROW_LATE_LOOK_MS more after a late first look", () => {
  const fake = makeGrowTile("wait");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()} board={growBoard({ leaveAtMs: 1000 })}
  />);
  loadedFace();
  advance(0);
  const late = 1000 + GROW_READY_MAX_MS + 30;
  advance(late);
  advance(late + GROW_LATE_LOOK_MS - 1);
  expect(fake.dispose).not.toHaveBeenCalled();
  advance(late + GROW_LATE_LOOK_MS);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.paint).not.toHaveBeenCalled();
});

it("prepares a solo Classic landing while it rests and uses the picture on the due frame", () => {
  const fake = makeGrowTile("wait");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  const due = 1000;
  const onComplete = vi.fn();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={onComplete} board={growBoard({ leaveAtMs: due })}
  />);
  loadedFace();
  advance(due - 32);
  expect(fake.poll).toHaveBeenCalledWith("prepare");
  expect(fake.paint).not.toHaveBeenCalled();

  fake.setPoll("grow");
  advance(due);
  expect(fake.paint.mock.calls[0]?.[0].t).toBe(0);
  advance(due + BOARD_LAND_MS + BOARD_LAND_PRESS_MS);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("starts the grow wait only when Classic can prepare a surviving flight", () => {
  const due = 1000;
  const departure = new GrowDeparture(due);
  const { signal } = new AbortController();
  const growMember = departure.join(signal);
  const peer = new AbortController();
  departure.join(peer.signal);
  peer.abort();
  // No renderer is registered while the WebGL face loader owns the card.
  expect(growMember.decide(due)).toBe("wait");

  const fake = makeGrowTile("wait");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()}
    board={{ ...growBoard({ leaveAtMs: due }), growMember, signal }}
  />);
  loadedFace();
  const readyAt = due + GROW_READY_MAX_MS + 16;
  advance(readyAt);
  advance(readyAt + GROW_LATE_LOOK_MS - 1);
  expect(fake.dispose).not.toHaveBeenCalled();
  advance(readyAt + GROW_LATE_LOOK_MS);
  expect(growMember.choice()).toBeUndefined();
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.paint).not.toHaveBeenCalled();
});

it("keeps the first solo grow deadline when Classic takes over a decoded WebGL flight", () => {
  const due = 1000;
  const growWaitUntilMs = due + GROW_READY_MAX_MS;
  const { signal } = new AbortController();
  const growMember = new GrowDeparture(due).join(signal);
  const fake = makeGrowTile("wait");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()}
    board={{ ...growBoard({ leaveAtMs: due, growWaitUntilMs }), signal, growMember }}
  />);
  loadedFace();

  advance(growWaitUntilMs - 16);
  expect(fake.dispose).not.toHaveBeenCalled();
  advance(growWaitUntilMs);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.paint).not.toHaveBeenCalled();
});

it("holds at the origin for a waiting grow tile and gives up after GROW_READY_MAX_MS", () => {
  const fake = makeGrowTile("wait");
  growMock.create.mockReturnValue(fake.tile);
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={onComplete} board={growBoard()}
  />);
  const face = loadedFace();
  advance(0);
  expect(growMock.create).toHaveBeenCalledWith(7, face, 45);
  expect(fake.paint).not.toHaveBeenCalled();
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  const start = shell.style.transform;
  advance(GROW_READY_MAX_MS - 1);
  expect(shell.style.transform).toBe(start);
  expect(fake.dispose).not.toHaveBeenCalled();

  advance(GROW_READY_MAX_MS);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(shell.style.transform).toBe(start);
  advance(GROW_READY_MAX_MS + 60);
  expect(shell.style.transform).not.toBe(start);
  advance(GROW_READY_MAX_MS + BOARD_LAND_MS + BOARD_LAND_PRESS_MS);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("holds at the origin until the departure face image loads", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()} board={growBoard()}
  />);
  const face = document.querySelector<HTMLImageElement>("[data-board-card-flight] img")!;
  Object.defineProperty(face, "complete", { configurable: true, value: false });
  Object.defineProperty(face, "naturalWidth", { configurable: true, value: 0 });
  advance(0);
  expect(growMock.create).not.toHaveBeenCalled();
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  const start = shell.style.transform;
  advance(50);
  expect(shell.style.transform).toBe(start);

  Object.defineProperty(face, "complete", { configurable: true, value: true });
  Object.defineProperty(face, "naturalWidth", { configurable: true, value: 100 });
  advance(66);
  expect(growMock.create).toHaveBeenCalledWith(7, face, 45);
  expect(fake.paint).toHaveBeenCalled();
  expect(shell.style.opacity).toBe("0");
});

it("takes over a Classic flight mounted mid-flight once the grow tile is ready, without holding", () => {
  const fake = makeGrowTile("wait");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const startedAtMs = 1000;
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT}
    mode="resolve-permanent"
    onComplete={vi.fn()}
    board={growBoard({ leaveAtMs: startedAtMs, startedAtMs })}
  />);
  loadedFace();
  advance(startedAtMs + 50);
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  expect(growMock.create).toHaveBeenCalledTimes(1);
  expect(fake.paint).not.toHaveBeenCalled();
  expect(shell.style.visibility).toBe("visible");
  const start = "translate(68.5px, 156px) rotate(0deg) scale(1, 1)";
  expect(shell.style.transform).not.toBe(start);

  fake.setPoll("grow");
  advance(startedAtMs + 66);
  expect(fake.paint).toHaveBeenCalledTimes(1);
  expect(shell.style.opacity).toBe("0");
});

it("waits for the middle when Classic takes over a hidden-hand landing in flight", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const startedAtMs = 1000;
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={null} mode="resolve-permanent" onComplete={vi.fn()}
    board={growBoard({ leaveAtMs: startedAtMs, startedAtMs }, SNAPSHOT)}
  />);
  loadedFace();
  advance(startedAtMs + BOARD_LAND_MS * 0.25);
  expect(growMock.create).toHaveBeenCalledTimes(1);
  expect(fake.paint).not.toHaveBeenCalled();
  advance(startedAtMs + BOARD_LAND_MS * 0.6);
  expect(fake.paint).toHaveBeenCalledTimes(1);
});

it("grows a hidden-hand Classic landing from the arrival face once the back turns away", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={null} mode="resolve-permanent" onComplete={onComplete} board={growBoard(undefined, SNAPSHOT)}
  />);
  const face = loadedFace();
  advance(0);
  expect(growMock.create).toHaveBeenCalledWith(7, face, 45);
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  // The back is showing: the grow picture waits for the flip at the middle.
  expect(fake.paint).not.toHaveBeenCalled();
  expect(shell.style.visibility).toBe("visible");
  advance(BOARD_LAND_MS * 0.25);
  expect(fake.paint).not.toHaveBeenCalled();

  advance(BOARD_LAND_MS * 0.5);
  expect(fake.paint).toHaveBeenCalledTimes(1);
  expect(fake.paint.mock.calls[0][0].t).toBeCloseTo(0.5, 6);
  expect(shell.style.opacity).toBe("0");
  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_MS);
  expect(fake.finish).toHaveBeenCalledTimes(1);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("holds at the origin for a hidden-hand landing until the arrival face loads", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={null} mode="resolve-permanent" onComplete={vi.fn()} board={growBoard(undefined, SNAPSHOT)}
  />);
  const face = document.querySelector<HTMLImageElement>("[data-board-card-flight] img")!;
  const parent = face.parentElement!;
  face.remove();
  Object.defineProperty(face, "complete", { configurable: true, value: false });
  Object.defineProperty(face, "naturalWidth", { configurable: true, value: 0 });
  advance(0);
  expect(growMock.create).not.toHaveBeenCalled();
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  const start = shell.style.transform;
  advance(50);
  expect(shell.style.transform).toBe(start);

  parent.append(face);
  Object.defineProperty(face, "complete", { configurable: true, value: true });
  Object.defineProperty(face, "naturalWidth", { configurable: true, value: 100 });
  advance(66);
  expect(growMock.create).toHaveBeenCalledWith(7, face, 45);
  expect(fake.paint).not.toHaveBeenCalled();
  advance(66 + BOARD_LAND_MS * 0.5);
  expect(fake.paint).toHaveBeenCalledTimes(1);
});

it("keeps a different departing picture until the middle, then paints the arriving grow picture", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const endFace = { ...SNAPSHOT, cardName: "Grizzly Bears" };
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()} board={growBoard(undefined, endFace)}
  />);
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  const [arrival, departure] = Array.from((shell.firstElementChild as HTMLElement).children) as HTMLElement[];
  const arrivalFace = arrival.querySelector<HTMLImageElement>("img")!;
  const departureFace = departure.querySelector<HTMLImageElement>("img")!;
  for (const img of [arrivalFace, departureFace]) {
    Object.defineProperty(img, "complete", { configurable: true, value: true });
    Object.defineProperty(img, "naturalWidth", { configurable: true, value: 100 });
  }
  advance(0);
  expect(growMock.create).toHaveBeenCalledWith(7, arrivalFace, 45);
  expect(fake.paint).not.toHaveBeenCalled();
  expect(departure.style.visibility).toBe("inherit");
  expect(arrival.style.visibility).toBe("hidden");

  advance(BOARD_LAND_MS * 0.25);
  expect(fake.paint).not.toHaveBeenCalled();
  expect(departure.style.visibility).toBe("inherit");

  advance(BOARD_LAND_MS * 0.5);
  expect(fake.paint).toHaveBeenCalledTimes(1);
  expect(fake.paint.mock.calls[0][0].t).toBeCloseTo(0.5, 6);
  expect(shell.style.opacity).toBe("0");
});

it("paints the grow picture from the start when both faces are the same picture", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()} board={growBoard(undefined, SNAPSHOT)}
  />);
  const face = loadedFace();
  advance(0);
  expect(growMock.create).toHaveBeenCalledWith(7, face, 45);
  expect(fake.paint).toHaveBeenCalledTimes(1);
});

it("keeps painting the grow picture when one face's picture changes after the first paint", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()} board={growBoard(undefined, { ...SNAPSHOT })}
  />);
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  const [arrival, departure] = Array.from((shell.firstElementChild as HTMLElement).children) as HTMLElement[];
  const arrivalFace = arrival.querySelector<HTMLImageElement>("img")!;
  const departureFace = departure.querySelector<HTMLImageElement>("img")!;
  for (const img of [arrivalFace, departureFace]) {
    Object.defineProperty(img, "complete", { configurable: true, value: true });
    Object.defineProperty(img, "naturalWidth", { configurable: true, value: 100 });
  }
  advance(0);
  expect(fake.paint).toHaveBeenCalledTimes(1);
  expect(shell.style.opacity).toBe("0");

  // One face's art resolves to a different printing after the overlay has painted.
  departureFace.src = "https://cards.scryfall.io/normal/front/1/2/grizzlybears.jpg?1";
  advance(BOARD_LAND_MS * 0.25);
  expect(fake.paint).toHaveBeenCalledTimes(2);
  expect(shell.style.opacity).toBe("0");
});
