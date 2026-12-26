import type { Mesh, Object3D, Points, Scene } from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { fakeWarmUpGl } from "../../../../test/helpers/cardVfxWarmUp.ts";
import { ANSWER_MAX_MS, ANSWER_MIN_LOOKS, initCardVfxScene } from "../cardVfxScene.ts";

type Step = { kind: "create" | "compile" | "fence" | "draw" | "dispose" | "release"; drawn?: Object3D[]; object?: Object3D };

// The WebGL boundary and the board's quiet are doubles; the real scene decides
// what it compiles, draws and waits for in each turn.
const world = vi.hoisted(() => ({
  steps: [] as Step[],
  programs: [] as object[],
  turns: [] as Array<() => void>,
  parallel: false,
  signalled: true,
  linked: true as boolean | object,
  broken: false,
  lost: false,
}));

vi.mock("../quietTurns.ts", () => ({
  createQuietTurns: () => {
    let ended = false;
    const quiet = () => new Promise<void>((resolve) => {
      world.turns.push(() => { if (!ended) resolve(); });
    });
    return { quiet, dispose: () => { ended = true; } };
  },
}));

vi.mock("three", async (importOriginal) => {
  const three = await importOriginal<typeof import("three")>();
  class FakeWebGLRenderer {
    readonly info = { programs: [] as Array<{ program: object }> };
    constructor() {
      world.steps.push({ kind: "create" });
    }
    getContext() {
      return {
        ...fakeWarmUpGl(),
        getExtension: () => (world.parallel ? { COMPLETION_STATUS_KHR: 0x91b1 } : null),
        getProgramParameter: (program: object, name: number) => {
          // Any other question about a program waits for its link.
          expect(name).toBe(0x91b1);
          return world.linked === true || world.linked === program;
        },
        isContextLost: () => world.lost,
        fenceSync: () => {
          world.steps.push({ kind: "fence" });
          return {};
        },
        getSyncParameter: () => (world.signalled ? 1 : 0),
      };
    }
    setClearColor() {}
    setSize() {}
    setPixelRatio() {}
    initTexture() {}
    compile(object: Object3D) {
      const program = {};
      this.info.programs.push({ program });
      world.programs.push(program);
      world.steps.push({ kind: "compile", object });
    }
    render(scene: Scene) {
      if (world.broken) throw new Error("no draw");
      const drawn: Object3D[] = [];
      scene.traverseVisible((object) => {
        if ((object as Mesh).isMesh || (object as Points).isPoints) drawn.push(object);
      });
      world.steps.push({ kind: "draw", drawn });
    }
    dispose() {
      world.steps.push({ kind: "dispose" });
    }
    forceContextLoss() {
      world.steps.push({ kind: "release" });
    }
  }
  return { ...three, WebGLRenderer: FakeWebGLRenderer };
});

const count = (kind: Step["kind"]) => world.steps.filter((step) => step.kind === kind).length;

/** Settles the turn the warm-up waits for and lets it run to its next wait. */
async function takeTurn() {
  world.turns.shift()?.();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

async function takeTurnsUntil(done: () => boolean) {
  for (let turns = 0; turns < 2000 && !done(); turns += 1) await takeTurn();
  expect(done()).toBe(true);
}

let canvas: HTMLCanvasElement;
let end: () => void;
const callbacks = {
  backImage: null,
  effectMissed: () => false,
  onReady: vi.fn(),
  onFailed: vi.fn(),
  onContextLost: vi.fn(),
  onContextRestored: vi.fn(),
};

beforeEach(() => {
  Object.assign(world, { parallel: false, signalled: true, linked: true, broken: false, lost: false });
  world.steps.length = 0;
  world.programs.length = 0;
  world.turns.length = 0;
  vi.clearAllMocks();
  canvas = document.createElement("canvas");
  end = initCardVfxScene(canvas, callbacks);
});

afterEach(() => {
  end();
  vi.restoreAllMocks();
});

describe("the card VFX warm-up", () => {
  it("draws every compiled object once, one per frame, and is ready only then", async () => {
    await takeTurnsUntil(() => callbacks.onReady.mock.calls.length > 0);

    const draws = world.steps.filter((step) => step.kind === "draw");
    for (const { drawn } of draws) expect(drawn).toHaveLength(1);
    const compiled = world.steps.filter((step) => step.kind === "compile").map((step) => step.object);
    expect(compiled.length).toBeGreaterThan(20);
    expect(draws.map(({ drawn }) => drawn![0])).toEqual(compiled);
    expect(callbacks.onReady).toHaveBeenCalledTimes(1);
    expect(count("create")).toBe(1);
  });

  it("per turn draws one object at most, and only then starts the next", async () => {
    let before = 0;
    await takeTurnsUntil(() => {
      const turn = world.steps.slice(before).map((step) => step.kind).filter((kind) => kind === "compile" || kind === "draw");
      expect([[], ["compile"], ["draw"], ["draw", "compile"]]).toContainEqual(turn);
      before = world.steps.length;
      return callbacks.onReady.mock.calls.length > 0;
    });
  });

  it("without parallel linking, sends no further program while the GPU is behind", async () => {
    await takeTurnsUntil(() => count("compile") === 1);
    world.signalled = false;

    for (let frame = 0; frame < 20; frame += 1) await takeTurn();
    expect(count("compile")).toBe(1);
    expect(count("draw")).toBe(0);

    world.signalled = true;
    await takeTurnsUntil(() => count("draw") === 1);
    expect(count("compile")).toBe(2);
  });

  it("stops using fences once one never signals over many looks, and still gets ready", async () => {
    await takeTurnsUntil(() => count("compile") === 1);
    world.signalled = false;
    const now = performance.now();
    // The time alone does not decide: a long hold passes without a look.
    vi.spyOn(performance, "now").mockReturnValue(now + ANSWER_MAX_MS + 1000);
    for (let looks = 0; looks < ANSWER_MIN_LOOKS - 5; looks += 1) await takeTurn();
    expect(count("draw")).toBe(0);

    await takeTurnsUntil(() => callbacks.onReady.mock.calls.length > 0);
    expect(count("fence")).toBe(2);
  });

  it("tries fences again after a restored context", async () => {
    await takeTurnsUntil(() => count("compile") === 1);
    world.signalled = false;
    const now = performance.now();
    vi.spyOn(performance, "now").mockReturnValue(now + ANSWER_MAX_MS + 1000);
    await takeTurnsUntil(() => count("draw") === 2);
    const fences = count("fence");
    world.signalled = true;
    canvas.dispatchEvent(new Event("webglcontextlost"));
    canvas.dispatchEvent(new Event("webglcontextrestored"));
    await takeTurnsUntil(() => callbacks.onReady.mock.calls.length > 0);
    expect(count("fence")).toBeGreaterThan(fences + 20);
  });

  it("leaves an error on a context that is already gone to the context's own event", async () => {
    world.broken = world.lost = true;
    for (let turns = 0; turns < 20; turns += 1) await takeTurn();
    expect(count("dispose")).toBe(0);
    expect(callbacks.onFailed).not.toHaveBeenCalled();

    canvas.dispatchEvent(new Event("webglcontextlost"));
    world.broken = world.lost = false;
    canvas.dispatchEvent(new Event("webglcontextrestored"));
    await takeTurnsUntil(() => callbacks.onReady.mock.calls.length > 0);
    expect(callbacks.onReady).toHaveBeenCalledTimes(1);
  });

  it("a draw that throws ends the scene and reports failure once", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    world.broken = true;
    await takeTurnsUntil(() => callbacks.onFailed.mock.calls.length > 0);
    for (let turns = 0; turns < 5; turns += 1) await takeTurn();
    expect(count("dispose")).toBe(1);
    expect(callbacks.onFailed).toHaveBeenCalledTimes(1);
    expect(callbacks.onReady).not.toHaveBeenCalled();
    end = () => {};
  });

  it("with parallel linking, starts every program and draws none before all are linked", async () => {
    world.parallel = true;
    world.linked = false;
    vi.spyOn(performance, "now").mockReturnValue(performance.now());
    let before = 0;
    for (let turns = 0; turns < 300; turns += 1) {
      await takeTurn();
      expect(count("compile") - before).toBeLessThanOrEqual(1);
      before = count("compile");
    }
    expect(count("compile")).toBeGreaterThan(20);
    // One that is linked is not all.
    world.linked = world.programs[0];
    for (let turns = 0; turns < 5; turns += 1) await takeTurn();
    expect(count("draw")).toBe(0);

    world.linked = true;
    await takeTurnsUntil(() => callbacks.onReady.mock.calls.length > 0);
    expect(count("draw")).toBe(count("compile"));
  });

  it("with parallel linking, draws anyway once no program reports its link for long", async () => {
    world.parallel = true;
    world.linked = false;
    const start = performance.now();
    const now = vi.spyOn(performance, "now").mockReturnValue(start);
    for (let turns = 0; turns < 300; turns += 1) await takeTurn();
    expect(count("draw")).toBe(0);
    now.mockReturnValue(start + ANSWER_MAX_MS);
    await takeTurnsUntil(() => callbacks.onReady.mock.calls.length > 0);
    expect(count("draw")).toBe(count("compile"));
  });

  it.each([
    ["before the renderer exists", () => true, 0],
    ["after a compile", () => count("compile") === 1, 1],
    ["after a draw", () => count("draw") === 1, 1],
  ])("ends %s: nothing further runs and the renderer is disposed", async (_when, reached, disposals) => {
    await takeTurnsUntil(reached);
    end();
    const steps = world.steps.length;

    for (let turns = 0; turns < 5; turns += 1) await takeTurn();
    expect(world.steps).toHaveLength(steps);
    expect(count("dispose")).toBe(disposals);
    expect(count("release")).toBe(disposals);
    expect(callbacks.onReady).not.toHaveBeenCalled();
    end = () => {};
  });

  it("a context lost during the warm-up and restored warms the same renderer from the start, once", async () => {
    await takeTurnsUntil(() => count("draw") === 3);
    canvas.dispatchEvent(new Event("webglcontextlost"));
    const steps = world.steps.length;
    await takeTurn();
    expect(world.steps).toHaveLength(steps);

    canvas.dispatchEvent(new Event("webglcontextrestored"));
    await takeTurnsUntil(() => callbacks.onReady.mock.calls.length > 0);
    const again = world.steps.slice(steps).filter((step) => step.kind === "draw");
    expect(new Set(again.map(({ drawn }) => drawn![0])).size).toBe(again.length);
    expect(again.length).toBeGreaterThan(20);
    for (let turns = 0; turns < 5; turns += 1) await takeTurn();
    expect(callbacks.onReady).toHaveBeenCalledTimes(1);
    expect(count("create")).toBe(1);
  });
});
