import { act, cleanup, render, screen } from "@testing-library/react";
import { type ReactNode, useEffect } from "react";
import { flushSync } from "react-dom";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { audioManager } from "../../../audio/AudioManager.ts";
import type { GameObject } from "../../../adapter/types.ts";

import {
  BOARD_LAND_MS,
  BOARD_LAND_PRESS_MS,
  BOARD_LAND_PRESS_PEAK_MS,
  BOARD_LAND_PRESS_SCALE_X,
  BOARD_LAND_PRESS_SCALE_Y,
  boardFlightMs,
} from "../../../animation/boardMotion.ts";
import { GROW_LATE_LOOK_MS, GROW_READY_MAX_MS } from "../../../animation/growMotion.ts";
import { landingAtTakeoff } from "../../../animation/landingSpec.ts";
import type { BoardArcRequest } from "../../../animation/presenters/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { CastArcAnimation } from "../CastArcAnimation.tsx";
import type { GrowPaint, GrowTile } from "../cardVfx/growTile.ts";
import type * as FlightStyleModule from "../flightStyle.ts";

vi.mock("../../card/CardBackFallback.tsx", () => ({ CardBackFallback: () => <span>Card back</span> }));
vi.mock("../ResolvedAnimationImage.tsx", () => ({
  ResolvedAnimationImage: function Image({ snapshot, size, fallback, onExhausted }: {
    snapshot: { cardName: string }; size: string; fallback: ReactNode; onExhausted?: () => void;
  }) {
    useEffect(() => { if (!snapshot.cardName) onExhausted?.(); }, [snapshot.cardName, onExhausted]);
    if (!snapshot.cardName) return <span data-testid="fallback">{fallback}</span>;
    return (
      <span data-size={size}>
        <img
          src={`https://cards.scryfall.io/normal/front/8/f/${snapshot.cardName.replace(/[^a-z0-9]/gi, "")}.jpg?1783905591`}
          alt=""
        />
        <span data-testid="fallback">{fallback}</span>
      </span>
    );
  },
}));

const growMock = vi.hoisted(() => ({
  create: vi.fn<(id: number, face: HTMLImageElement, zIndex: number) => GrowTile | null>(),
}));
vi.mock("../cardVfx/growTile.ts", () => ({ createGrowTile: growMock.create }));

vi.mock("../../../services/scryfall.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../services/scryfall.ts")>()),
  resolveOracleIdSync: (name: string) => name.toLowerCase(),
  residentCardLayoutSync: (oracleId: string) => oracleId === HEXDRINKER_ORACLE ? "leveler" : "normal",
}));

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
const HEXDRINKER_ORACLE = "69bc2afd-9f53-47f2-b9c8-f12732784e10";
const LANDING_CARD = gameObjectFactory.withId(SNAPSHOT.objectId).named(SNAPSHOT.cardName).onBattlefield();
const LANDING_OBJECTS = buildObjectMap(LANDING_CARD.creature(1, 1).build());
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
  const tile = { poll, startTravel: () => pollResult === "grow", paint, preparePaint, finish, dispose };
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
  useGameStore.setState({ gameState: buildGameState({ objects: LANDING_OBJECTS }) });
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

it.each([2, 4])("reads all %i Classic destinations and clips before painting any flight in the step", (count) => {
  const { advance } = frames();
  const order: string[] = [];
  const flights = Array.from({ length: count }, (_, index) => ({
    ...growBoard({ leaveAtMs: 100, skipGrow: true }),
    objectId: index + 7,
    ownerId: index,
    opponentRow: true,
    aim: () => {
      order.push(`aim ${index}`);
      return TO;
    },
  }));
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.dataset.playerHud !== undefined) order.push(`hud ${this.dataset.playerHud}`);
    if (this.dataset.opponentHandClip !== undefined) order.push(`strip ${this.dataset.opponentHandClip}`);
    return new DOMRect(10, 20, 30, 40);
  });
  render(<>{flights.map((board) => (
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
    ...flights.flatMap((_, index) => [`aim ${index}`, `hud ${index}`]),
    ...flights.flatMap((_, index) => [
      `shell-width ${index}`, `shell-height ${index}`, `shell-transform ${index}`,
      `plate-clip ${index}`, `departure-visibility ${index}`,
    ]),
  ]);
  order.length = 0;
  advance(100 + BOARD_LAND_MS / 2);
  expect(order).toEqual([
    ...flights.flatMap((_, index) => [`aim ${index}`, `hud ${index}`]),
    ...flights.flatMap((_, index) => [
      `shell-width ${index}`, `shell-height ${index}`, `shell-transform ${index}`,
      `arrival-visibility ${index}`, `departure-visibility ${index}`,
    ]),
  ]);

  order.length = 0;
  advance(100 + BOARD_LAND_MS * 0.8);
  expect(order).toEqual([
    ...flights.flatMap((_, index) => [`aim ${index}`, `hud ${index}`, `strip ${index}`]),
    ...flights.flatMap((_, index) => [
      `shell-width ${index}`, `shell-height ${index}`, `shell-transform ${index}`,
      `strip-clip ${index}`,
    ]),
  ]);
  expect(growMock.create).not.toHaveBeenCalled();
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
  growMock.create.mockReturnValue(makeGrowTile().tile);
  useGameStore.setState({ gameState: buildGameState({ objects: LANDING_OBJECTS, derived: { mana_values: { 7: 6 } } }) });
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

  render(<CastArcAnimation snapshot={SNAPSHOT} mode="resolve-permanent" board={request()} onComplete={vi.fn()} />);
  loadedFace();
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
  growMock.create.mockReturnValue(makeGrowTile().tile);
  // Serra Angel — {3}{W}{W}.
  useGameStore.setState({ gameState: buildGameState({ objects: LANDING_OBJECTS, derived: { mana_values: { 7: 5 } } }) });
  const from = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
  const to = { x: 360, y: 445, w: 120, h: 90, angleDeg: 0 };
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={onComplete} board={{
    objectId: 7, ownerId: 0, snapshotSeq: 1, from, aim: () => to,
    accepts: () => true, stillThere: () => true, endFace: null,
  }} />);
  loadedFace();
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
  growMock.create.mockReturnValue(makeGrowTile().tile);
  // Colossal Dreadmaw — {4}{G}{G}: press 1.04 / 0.93.
  useGameStore.setState({ gameState: buildGameState({ objects: LANDING_OBJECTS, derived: { mana_values: { 7: 6 } } }) });
  const from = { x: 100, y: 200, w: 63, h: 88, angleDeg: 0 };
  const to = { ...from, x: 300, y: 200 };
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation snapshot={SNAPSHOT} mode="resolve-permanent" timeScale={2} onComplete={onComplete} board={{
    objectId: 7, ownerId: 0, snapshotSeq: 1, from, aim: () => to,
    accepts: () => true, stillThere: () => true, endFace: null,
  }} />);
  loadedFace();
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
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={onComplete} board={growBoard()}
  />);
  const face = loadedFace();
  advance(0);
  expect(growMock.create).toHaveBeenCalledWith(7, face, 45);
  expect(fake.paint).toHaveBeenCalledTimes(1);
  expect(fake.paint.mock.calls[0][0]).toMatchObject({
    x: FROM.x, y: FROM.y, angleDeg: 0, flip: 0, t: 0, progress: 0, from: FROM, toWidth: TO.w,
  });
  const shell = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]')!;
  expect(shell.style.visibility).toBe("hidden");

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

it("shows the card and completes after the press when a painted grow tile goes stale", () => {
  const fake = makeGrowTile("grow");
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation
    snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={onComplete} board={growBoard()}
  />);
  const shell = loadedFace().closest<HTMLElement>("[data-board-card-flight]")!;
  advance(0);
  expect(fake.paint).toHaveReturnedWith("drawn");
  expect(shell.style.visibility).toBe("hidden");
  fake.setPaintResult("stale");
  advance(16);
  expect(shell.style.visibility).toBe("visible");
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  const end = BOARD_LAND_MS + BOARD_LAND_PRESS_MS;
  advance(end - 1);
  expect(onComplete).not.toHaveBeenCalled();
  advance(end);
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

it("holds only fifty milliseconds more when the first look misses its deadline", () => {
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

it.each([2, 3, 4])("flies %i Classic arrivals on main's path and release clock", (count) => {
  expect([BOARD_LAND_MS, BOARD_LAND_PRESS_MS]).toEqual([280, 110]);
  growMock.create.mockReturnValue(makeGrowTile("wait").tile);
  const { advance } = frames();
  const complete = vi.fn();
  render(<>
    {Array.from({ length: count }, (_, index) => (
      <CastArcAnimation key={index} snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={complete}
        board={{ ...growBoard({ leaveAtMs: 1000, skipGrow: true }), objectId: 7 + index }} />
    ))}
  </>);
  const flights = document.querySelectorAll<HTMLElement>("[data-board-card-flight]");
  expect(flights).toHaveLength(count);
  flights.forEach(loadedFace);
  advance(1000);
  expect(complete).not.toHaveBeenCalled();
  advance(1000 + BOARD_LAND_MS / 4);
  const progress = 0.15625; // Main's smoothstep at t = 1/4.
  const width = FROM.w + (TO.w - FROM.w) * progress;
  const left = FROM.x + (TO.x - FROM.x) * progress - width / 2;
  for (const flight of flights) {
    expect(flight.style.width).toBe(`${width}px`);
    expect(flight.style.transform).toContain(`translate(${left}px,`);
  }
  advance(1000 + BOARD_LAND_MS + BOARD_LAND_PRESS_MS / 2);
  for (const flight of flights) expect(flight.style.transform).toContain("scale(1.012, 0.98)");
  advance(1000 + BOARD_LAND_MS + BOARD_LAND_PRESS_MS - 1);
  expect(complete).not.toHaveBeenCalled();
  advance(1000 + BOARD_LAND_MS + BOARD_LAND_PRESS_MS);
  expect(growMock.create).not.toHaveBeenCalled();
  expect(complete).toHaveBeenCalledTimes(count);
});

const coldLandings: { label: string; object: GameObject; missing?: boolean }[] = [
  { label: "a leveler", object: LANDING_CARD.named("Hexdrinker").creature(2, 1).build({
    printed_ref: { oracle_id: HEXDRINKER_ORACLE, face_name: "Hexdrinker" },
  }) },
  { label: "a Class", object: LANDING_CARD.named("Ranger Class").enchantment().params({ card_types: { subtypes: ["Class"] } }).build() },
  { label: "a Saga", object: LANDING_CARD.named("History of Benalia").enchantment().params({ card_types: { subtypes: ["Saga"] } }).build() },
  { label: "a split card", object: LANDING_CARD.named("Dollmaker's Shop // Porcelain Gallery").enchantment().build() },
  { label: "a battle", object: LANDING_CARD.named("Invasion of Zendikar").params({ card_types: { core_types: ["Battle"] } }).build() },
  { label: "a planeswalker", object: LANDING_CARD.named("Jace, the Mind Sculptor").planeswalker().build() },
  { label: "a token without a picture", object: LANDING_CARD.named("Soldier").creature().build({ is_token: true, display_source: "Token" }), missing: true },
  { label: "a face-down card", object: LANDING_CARD.named("Face-down card").creature().build({ face_down: true }) },
];

it.each([
  { label: "full-card display", display: "full_card", wait: 0 },
  { label: "a late picture", display: "art_crop", wait: GROW_READY_MAX_MS },
  { label: "a single card without a picture", display: "art_crop", wait: 0, missing: true },
  { label: "an incompatible image source", display: "art_crop", wait: 0, incompatible: true },
  ...coldLandings.map((row) => ({ ...row, display: "art_crop" as const, wait: 0 })),
] as const)("matches main's Classic arc, press and release for $label", (row) => {
  const { display, wait } = row;
  const { battlefieldCardDisplay } = usePreferencesStore.getState();
  usePreferencesStore.setState({ battlefieldCardDisplay: display });
  try {
    const object = "object" in row ? row.object : undefined;
    if (object) useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(object) }),
    });
    const grow = makeGrowTile("wait");
    growMock.create.mockReturnValue(grow.tile);
    const { advance } = frames();
    const complete = vi.fn();
    const missing = "missing" in row && row.missing;
    const cardName = missing ? "" : object?.name ?? SNAPSHOT.cardName;
    const snapshot = { ...SNAPSHOT, cardName };
    render(<CastArcAnimation snapshot={snapshot} mode="resolve-permanent" onComplete={complete}
      board={growBoard({ leaveAtMs: 1000 })} />);
    const shell = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
    if ("incompatible" in row) shell.querySelector("img")!.src = "/incompatible.png";
    if (!missing && (object || "incompatible" in row)) expect(shell.querySelector("img")?.naturalWidth).toBe(0);
    else if (!missing) loadedFace(shell);
    const takeoff = 1000 + wait;
    advance(999);
    const restingTransform = shell.style.transform;
    advance(1000);
    expect(shell.style.transform).toBe(restingTransform);
    if (wait > 0) advance(takeoff);
    advance(takeoff + 1);
    expect(shell.style.transform).not.toBe(restingTransform);
    advance(takeoff + 70);
    const x = Number(/translate\(([-\d.]+)px/.exec(shell.style.transform)?.[1]);
    expect(x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * 0.15625 - (FROM.w + (TO.w - FROM.w) * 0.15625) / 2, 6);

    advance(takeoff + 335);
    const [scaleX, scaleY] = (/scale\(([^)]+)\)/.exec(shell.style.transform)?.[1] ?? "").split(", ").map(Number);
    expect(scaleX).toBeCloseTo(BOARD_LAND_PRESS_SCALE_X, 6);
    expect(scaleY).toBeCloseTo(BOARD_LAND_PRESS_SCALE_Y, 6);
    expect(complete).not.toHaveBeenCalled();
    advance(takeoff + 389);
    expect(complete).not.toHaveBeenCalled();
    advance(takeoff + 390);
    expect(growMock.create).toHaveBeenCalledTimes(wait > 0 ? 1 : 0);
    expect(grow.paint).not.toHaveBeenCalled();
    expect(complete).toHaveBeenCalledTimes(1);
  } finally {
    usePreferencesStore.setState({ battlefieldCardDisplay });
  }
});

it("resumes a growing WebGL flight on its original curve and press in Classic", () => {
  const startedAtMs = 1000;
  const complete = vi.fn();
  const { advance } = frames();
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { 7: 6 } } }) });
  const landing = landingAtTakeoff(7, makeGrowTile().tile);
  // The profile was chosen with mana value six, so a fresh lookup would get the wrong press.
  useGameStore.getState().reset();
  render(<CastArcAnimation snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={complete}
    board={growBoard({ leaveAtMs: startedAtMs, startedAtMs, landing })} />);
  const shell = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
  advance(startedAtMs + 70);
  const progress = 0.25 ** 1.6;
  const x = Number(/translate\(([-\d.]+)px/.exec(shell.style.transform)?.[1]);
  expect(x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * progress - (FROM.w + (TO.w - FROM.w) * progress) / 2, 6);
  advance(startedAtMs + 310);
  expect(shell.style.transform).toContain("scale(1.04, 0.93)");
  advance(startedAtMs + 389);
  expect(complete).not.toHaveBeenCalled();
  advance(startedAtMs + 390);
  expect(complete).toHaveBeenCalledTimes(1);
  expect(growMock.create).not.toHaveBeenCalled();
});

it("uses the WebGL grow deadline when Classic takes over a resting flight", () => {
  const fake = makeGrowTile("wait");
  growMock.create.mockReturnValue(fake.tile);
  const { advance } = frames();
  const due = 1000;
  const deadline = due + GROW_READY_MAX_MS;
  render(<CastArcAnimation snapshot={SNAPSHOT} mode="resolve-permanent" onComplete={vi.fn()}
    board={growBoard({ leaveAtMs: due, growWaitUntilMs: deadline })} />);
  loadedFace();
  advance(deadline - 16);
  expect(fake.dispose).not.toHaveBeenCalled();
  advance(deadline);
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
  expect(shell.style.visibility).toBe("hidden");
});

it("keeps the Classic card visible when a grow picture could load after a mid-flight takeover", () => {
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
  expect(fake.paint).not.toHaveBeenCalled();
  expect(shell.style.visibility).toBe("visible");
  const start = "translate(68.5px, 156px) rotate(0deg) scale(1, 1)";
  expect(shell.style.transform).not.toBe(start);

  fake.setPoll("grow");
  advance(startedAtMs + 66);
  expect(shell.style.visibility).toBe("visible");
  expect(growMock.create).not.toHaveBeenCalled();
  expect(fake.paint).not.toHaveBeenCalled();
});

it("keeps the Classic card visible when it takes over a hidden-hand landing in flight", () => {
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
  expect(fake.paint).not.toHaveBeenCalled();
  advance(startedAtMs + BOARD_LAND_MS * 0.6);
  expect(growMock.create).not.toHaveBeenCalled();
  expect(fake.paint).not.toHaveBeenCalled();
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
  expect(shell.style.visibility).toBe("hidden");
  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_MS);
  expect(fake.finish).toHaveBeenCalledTimes(1);
  expect(onComplete).toHaveBeenCalledTimes(1);
});

it("keeps the Classic travel curve and uses the ordinary press when grow goes stale before the hidden-hand flip", () => {
  const fake = makeGrowTile();
  fake.setPaintResult("drawn");
  growMock.create.mockReturnValue(fake.tile);
  const onComplete = vi.fn();
  const { advance } = frames();
  render(<CastArcAnimation snapshot={null} mode="resolve-permanent" onComplete={onComplete}
    board={growBoard(undefined, SNAPSHOT)} />);
  const face = loadedFace();
  const shell = face.closest<HTMLElement>("[data-board-card-flight]")!;
  const [arrival, departure] = Array.from(shell.firstElementChild!.children) as HTMLElement[];
  expect(arrival).toContainElement(face);

  advance(0);
  advance(BOARD_LAND_MS * 0.25);
  expect(growMock.create).toHaveBeenCalledWith(7, face, 45);
  expect(fake.paint).not.toHaveBeenCalled();
  expect(arrival.style.visibility).toBe("hidden");
  expect(departure.style.visibility).toBe("inherit");
  const beforeFlip = shell.style.transform;

  fake.setPaintResult("stale");
  advance(BOARD_LAND_MS * 0.5);
  expect(fake.paint).toHaveReturnedWith("stale");
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(onComplete).not.toHaveBeenCalled();
  expect(shell.style.visibility).toBe("visible");
  expect(arrival.style.visibility).toBe("inherit");
  expect(departure.style.visibility).toBe("hidden");
  expect(shell.style.transform).not.toBe(beforeFlip);
  const t = 0.75;
  advance(BOARD_LAND_MS * t);
  const left = Number(/translate\(([-\d.]+)px/.exec(shell.style.transform)?.[1]);
  const progress = t ** 1.6;
  expect(left).toBeCloseTo(FROM.x + (TO.x - FROM.x) * progress - (FROM.w + (TO.w - FROM.w) * progress) / 2, 6);

  advance(BOARD_LAND_MS + BOARD_LAND_PRESS_MS / 2);
  expect(shell.style.transform).toContain(`scale(${BOARD_LAND_PRESS_SCALE_X}, ${BOARD_LAND_PRESS_SCALE_Y})`);

  const end = BOARD_LAND_MS + BOARD_LAND_PRESS_MS;
  advance(end - 1);
  expect(onComplete).not.toHaveBeenCalled();
  advance(end);
  expect(onComplete).toHaveBeenCalledTimes(1);
  expect(fake.paint).toHaveBeenCalledTimes(1);
  expect(fake.finish).not.toHaveBeenCalled();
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
  expect(shell.style.visibility).toBe("hidden");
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
  expect(shell.style.visibility).toBe("hidden");

  // One face's art resolves to a different printing after the overlay has painted.
  departureFace.src = "https://cards.scryfall.io/normal/front/1/2/grizzlybears.jpg?1";
  advance(BOARD_LAND_MS * 0.25);
  expect(fake.paint).toHaveBeenCalledTimes(2);
  expect(shell.style.visibility).toBe("hidden");
});

it.each([
  ["art_crop", undefined],
  [undefined, undefined],
  ["art_crop", "normal"],
] as const)("shows both faces in the picture its request asks for (%s, arrival %s)", (imageSize, arrivalImageSize) => {
  const { advance } = frames();
  const from = { x: 40, y: 270, w: 90, h: 64, angleDeg: 0 };
  const face = SNAPSHOT;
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

it("matches main's Classic activation copy through its first landed frame", () => {
  const { advance } = frames();
  const complete = vi.fn();
  const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
  audioManager.playSfxForStep([{
    event: { type: "AbilityActivated", data: { source_id: 7, player_id: 0, kind: "Normal", stack_entry: 8 } },
    duration: 0,
  }]);
  render(<CastArcAnimation snapshot={null} mode="activation-copy" onComplete={complete}
    board={{ ...growBoard(), aim: () => ({ ...FROM, x: 300 }) }} />);
  const shell = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
  advance(0);
  advance(0);
  advance(66);
  expect(shell.style.transform).toContain("translate(99.75px, 156px)");
  expect(shell.style.transform).toContain("scale(1, 1)");
  advance(263);
  expect(complete).not.toHaveBeenCalled();
  advance(264);
  expect(complete).not.toHaveBeenCalled();
  advance(280);
  expect(complete).toHaveBeenCalledTimes(1);
  expect(growMock.create).not.toHaveBeenCalled();
  expect(document.querySelector("[data-card-vfx]")).toBeNull();
  expect(sfx.mock.calls).toEqual([["AbilityActivated", 1]]);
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
  loadedFace(departure);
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
  expect(growMock.create).not.toHaveBeenCalled();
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
