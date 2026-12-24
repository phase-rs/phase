import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { RefObject } from "react";
import type { Mesh, Scene, ShaderMaterial, Texture } from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { DAMAGE_CAUSE_IMPACT_MS, GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS } from "../../../animation/types.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { LifeTotal } from "../../controls/LifeTotal.tsx";
import { AnimationOverlay } from "../AnimationOverlay.tsx";
import { applyScreenShake } from "../ScreenShake.tsx";

// Only the WebGL boundary is replaced: the real card effect layer, scene and
// strike code run on a renderer that draws nothing.
/** For each submitted frame, whether it drew a flurry's impact ring. */
const drawnImpacts = vi.hoisted(() => [] as boolean[]);
/** For each submitted frame: whether it drew a strike's impact ring and a
 *  struck copy, and how far that copy is knocked from rest. */
const drawnStrikes = vi.hoisted(() => [] as { ring: boolean; copy: boolean; push: number }[]);

// The board counts as quiet throughout, so the layer's warm-up needs no wait.
vi.mock("../cardVfx/quietTurns.ts", async () => {
  const { instantQuietTurns } = await import("../../../test/helpers/cardVfxWarmUp.ts");
  return { createQuietTurns: instantQuietTurns };
});
vi.mock("three", async (importOriginal) => {
  const three = await importOriginal<typeof import("three")>();
  const { fakeWarmUpGl } = await import("../../../test/helpers/cardVfxWarmUp.ts");
  class FakeWebGLRenderer {
    setClearColor() {}
    setSize() {}
    setPixelRatio() {}
    initTexture(_texture: Texture) {}
    readonly info = { programs: null };
    getContext() {
      return fakeWarmUpGl();
    }
    compile() {}
    render(scene: Scene) {
      const blow = scene.getObjectByName("damage-blow");
      drawnImpacts.push(Boolean(blow?.visible && blow.children.at(-1)?.visible));
      const strike = scene.getObjectByName("damage-strike");
      const copy = scene.getObjectByName("damage-hit");
      const uniforms = copy && ((copy.children[0] as Mesh).material as ShaderMaterial).uniforms;
      drawnStrikes.push({
        ring: Boolean(strike?.children.some((child) => child.visible && "RING" in (((child as Mesh).material as ShaderMaterial).defines ?? {}))),
        copy: Boolean(copy?.visible),
        push: uniforms?.uPush.value.length() ?? 0,
      });
    }
    dispose() {}
    forceContextLoss() {}
  }
  return { ...three, WebGLRenderer: FakeWebGLRenderer };
});

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: (name: string) => ({ src: `${name}.png`, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => BACK,
}));
const BACK = vi.hoisted(() => ({
  src: "back.png",
  isLoading: false,
  source: { kind: "installed", src: "back.png" },
  advanceFailedSource: () => {},
}));

vi.mock("../ParticleCanvas.tsx", () => ({ ParticleCanvas: () => null }));

vi.mock("../ScreenShake.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../ScreenShake.tsx")>();
  return { ...actual, applyScreenShake: vi.fn(actual.applyScreenShake) };
});

const CARD_W = 63;
const CARD_H = 88;
const containerRef = { current: null } as { current: HTMLDivElement | null };

function holdFrames() {
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (frame: FrameRequestCallback) => frames.push(frame));
  return frames;
}

async function runFrames(frames: FrameRequestCallback[]) {
  await act(async () => {
    for (const frame of frames.splice(0)) frame(performance.now());
  });
}

/** A permanent as the board lays it out, with its face loaded. */
function permanent(id: number, left: number) {
  const el = document.createElement("div");
  el.setAttribute("data-permanent-card", String(id));
  el.setAttribute("data-object-id", String(id));
  const img = document.createElement("img");
  Object.defineProperty(img, "complete", { configurable: true, get: () => true });
  for (const node of [el, img]) {
    Object.defineProperty(node, "offsetWidth", { configurable: true, value: CARD_W });
    Object.defineProperty(node, "offsetHeight", { configurable: true, value: CARD_H });
  }
  el.getBoundingClientRect = () => new DOMRect(left, 300, CARD_W, CARD_H);
  el.appendChild(img);
  document.body.appendChild(el);
  return el;
}

async function advance(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

function mountGame() {
  containerRef.current = document.body.appendChild(document.createElement("div"));
  render(
    <>
      <AnimationOverlay containerRef={containerRef as RefObject<HTMLDivElement | null>} />
      <div data-player-hud={1}>
        <LifeTotal playerId={1} hideLabel pop />
      </div>
    </>,
  );
}

function enqueue(events: GameEvent[]) {
  act(() => {
    useAnimationStore.getState().enqueueSteps(normalizeEvents(events), 1);
  });
}

function painted(amount: string) {
  return {
    floats: screen.queryAllByText(amount).length,
    pops: document.querySelectorAll(`[data-pop="${amount}"]`).length,
  };
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  vi.stubGlobal("WebGL2RenderingContext", class {});
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  currentSnapshot.clear();
  usePreferencesStore.setState({ vfxQuality: "full", animationSpeedMultiplier: 1 });
  vi.mocked(applyScreenShake).mockClear();
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useAnimationStore.getState().setCardVfxReady(false);
  useGameStore.getState().reset();
  currentSnapshot.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("a fight through the real card effect layer", () => {
  // CR 701.14a, 120.3f: Kogla fights Daybreak Chaplain; each deals damage equal
  // to its power, and the Chaplain's lifelink gains its controller 1.
  const strikes: GameEvent = {
    type: "DamageDealt",
    data: { source_id: 11, target: { Object: 12 }, amount: 7, is_combat: false },
  };
  const returns: GameEvent = {
    type: "DamageDealt",
    data: { source_id: 12, target: { Object: 11 }, amount: 1, is_combat: false },
  };
  const gain: GameEvent = { type: "LifeChanged", data: { player_id: 1, amount: 1, new_total: { total: 21 } } };

  for (const [order, hits] of [
    ["the Chaplain's hit is reported first", [returns, strikes]],
    ["Kogla's hit is reported first", [strikes, returns]],
  ] as const) {
    it(`strikes in WebGL and lands both hits, the gain and 21 at its impact when ${order}`, async () => {
      usePreferencesStore.setState({ cardAnimationStyle: "webgl" });
      const kogla = gameObjectFactory.withId(11).named("Kogla, the Titan Ape").creature(7, 6).onBattlefield()
        .params({ display_visible_to_viewer: true }).build();
      const chaplain = gameObjectFactory.withId(12).named("Daybreak Chaplain").ownedBy(1).creature(1, 3).onBattlefield()
        .params({ display_visible_to_viewer: true }).build();
      useGameStore.setState({
        gameState: buildGameState({
          objects: buildObjectMap(kogla, chaplain),
          stack: [buildStackEntry({ id: 90, source_id: 11 })],
        }),
        engineCommitEpoch: 1,
      });
      const cards = [permanent(11, 100), permanent(12, 400)];
      mountGame();
      await act(async () => {
        await vi.dynamicImportSettled();
      });
      enqueue([{ type: "CounterAdded", data: { object_id: 11, counter_type: "P1P1", count: 1 } }]);
      fireEvent.load(document.querySelector('img[src="back.png"]')!);
      await advance(2000);
      expect(useAnimationStore.getState().cardVfxReady).toBe(true);
      expect(useAnimationStore.getState().activeStep).toBeNull();

      // Hold the layer's frames: its impact comes only when one is run.
      const frames = holdFrames();
      enqueue([...hits, gain]);
      const face = document.querySelector('img[src^="Daybreak Chaplain.png"]');
      expect(face).not.toBeNull();
      fireEvent.load(face!);
      await advance(1);
      await runFrames(frames); // the strike's first frame
      expect(frames.length).toBeGreaterThan(0);
      await advance(DAMAGE_CAUSE_IMPACT_MS + 100);
      for (const amount of ["-7", "-1", "+1"]) expect(painted(amount)).toEqual({ floats: 0, pops: 0 });
      expect(screen.getByText("20")).toBeInTheDocument();
      // Neither card is thrown as a Classic slam.
      for (const card of cards) expect(card.style.zIndex).not.toBe("100");
      await runFrames(frames);
      expect(painted("-7")).toEqual({ floats: 1, pops: 0 });
      expect(painted("-1")).toEqual({ floats: 1, pops: 0 });
      expect(painted("+1")).toEqual({ floats: 0, pops: 1 });
      expect(screen.getByText("21")).toBeInTheDocument();
    });
  }
});

describe("a blocked combat exchange in Classic", () => {
  // CR 702.9b, 510.2: Air Elemental blocks Flying Men; 4 and 1 damage land at once.
  const big: GameEvent = { type: "DamageDealt", data: { source_id: 12, target: { Object: 11 }, amount: 4, is_combat: true } };
  const small: GameEvent = { type: "DamageDealt", data: { source_id: 11, target: { Object: 12 }, amount: 1, is_combat: true } };

  for (const [order, hits] of [["first", [big, small]], ["second", [small, big]]] as const) {
    it(`shakes the board once, for the larger hit reported ${order}, as both numbers land`, async () => {
      usePreferencesStore.setState({ cardAnimationStyle: "classic" });
      useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
      permanent(11, 100);
      permanent(12, 400);
      mountGame();
      enqueue([...hits]);
      for (let elapsed = 0; elapsed < 2000 && painted("-4").floats === 0; elapsed += 16) {
        // Nothing shakes before contact.
        expect(applyScreenShake).not.toHaveBeenCalled();
        await advance(16);
      }
      expect(painted("-4")).toEqual({ floats: 1, pops: 0 });
      expect(painted("-1")).toEqual({ floats: 1, pops: 0 });
      expect(vi.mocked(applyScreenShake).mock.calls.map((call) => call[1])).toEqual(["medium"]);
    });
  }
});

describe("a damage flurry through the real card effect layer", () => {
  // Twelve Warrior tokens attack seat 1 unblocked (CR 120.3a).
  const events: GameEvent[] = [
    ...Array.from({ length: 12 }, (_, i): GameEvent[] => [
      { type: "LifeChanged", data: { player_id: 1, amount: -1, new_total: { total: 19 - i }, damage_source: 20 + i } },
      { type: "DamageDealt", data: { source_id: 20 + i, target: { Player: 1 }, amount: 1, is_combat: true } },
    ]).flat(),
    {
      type: "CombatDamageDealtToPlayer",
      data: { player_id: 1, source_amounts: Array.from({ length: 12 }, (_, i): [number, number] => [20 + i, 1]), total_damage: 12 },
    },
  ];

  it("keeps 20 and the step until a frame that draws the impact, however late", async () => {
    usePreferencesStore.setState({ cardAnimationStyle: "webgl" });
    useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
    permanent(11, 100);
    mountGame();
    const hud = document.querySelector<HTMLElement>('[data-player-hud="1"]')!;
    Object.defineProperty(hud, "offsetWidth", { configurable: true, value: 200 });
    Object.defineProperty(hud, "offsetHeight", { configurable: true, value: 60 });
    await act(async () => {
      await vi.dynamicImportSettled();
    });
    enqueue([{ type: "CounterAdded", data: { object_id: 11, counter_type: "P1P1", count: 1 } }]);
    fireEvent.load(document.querySelector('img[src="back.png"]')!);
    await advance(2000);
    expect(useAnimationStore.getState().cardVfxReady).toBe(true);

    // Hold the layer's frames: its impact comes only when one is run.
    const frames = holdFrames();
    enqueue(events);
    expect(frames.length).toBeGreaterThan(0);
    await advance(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS + 2000);
    expect(painted("-12")).toEqual({ floats: 0, pops: 0 });
    expect(screen.getByText("20")).toBeInTheDocument();
    expect(useAnimationStore.getState().activeStep).not.toBeNull();

    // The first frame comes after the whole burst would have played.
    drawnImpacts.length = 0;
    await runFrames(frames);
    expect(drawnImpacts).toEqual([true]);
    const shown = painted("-12");
    expect(shown.floats + shown.pops).toBe(1);
    expect(screen.getByText("8")).toBeInTheDocument();
    await advance(1);
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });

  it("draws no stale impact once the run has been cancelled", async () => {
    usePreferencesStore.setState({ cardAnimationStyle: "webgl" });
    useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
    permanent(11, 100);
    mountGame();
    const hud = document.querySelector<HTMLElement>('[data-player-hud="1"]')!;
    Object.defineProperty(hud, "offsetWidth", { configurable: true, value: 200 });
    Object.defineProperty(hud, "offsetHeight", { configurable: true, value: 60 });
    await act(async () => {
      await vi.dynamicImportSettled();
    });
    enqueue([{ type: "CounterAdded", data: { object_id: 11, counter_type: "P1P1", count: 1 } }]);
    fireEvent.load(document.querySelector('img[src="back.png"]')!);
    await advance(2000);
    expect(useAnimationStore.getState().cardVfxReady).toBe(true);

    const frames = holdFrames();
    enqueue(events);
    await advance(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS + 2000);
    act(() => useAnimationStore.getState().clearQueue());
    drawnImpacts.length = 0;
    await runFrames(frames);
    expect(drawnImpacts).toEqual([false]);
  });
});

describe("a spell's strike on a permanent through the real card effect layer", () => {
  // Lightning Bolt: "Lightning Bolt deals 3 damage to any target." Air
  // Elemental (4/4, "Flying") takes it (CR 120.3e).
  it("draws the impact and the struck copy together on a late frame, and rocks the copy on", async () => {
    usePreferencesStore.setState({ cardAnimationStyle: "webgl" });
    const bolt = gameObjectFactory.withId(20).named("Lightning Bolt").instant().colored("Red")
      .params({ zone: "Stack" }).build();
    const elemental = gameObjectFactory.withId(11).named("Air Elemental").ownedBy(1).creature(4, 4).onBattlefield()
      .params({ display_visible_to_viewer: true }).build();
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(bolt, elemental),
        stack: [buildStackEntry({ id: 20, source_id: 20 })],
      }),
      engineCommitEpoch: 1,
    });
    permanent(11, 100);
    const entry = permanent(30, 600);
    entry.removeAttribute("data-permanent-card");
    entry.removeAttribute("data-object-id");
    entry.setAttribute("data-stack-entry", "20");
    mountGame();
    await act(async () => {
      await vi.dynamicImportSettled();
    });
    enqueue([{ type: "CounterAdded", data: { object_id: 11, counter_type: "P1P1", count: 1 } }]);
    fireEvent.load(document.querySelector('img[src="back.png"]')!);
    await advance(2000);
    expect(useAnimationStore.getState().cardVfxReady).toBe(true);

    const frames = holdFrames();
    enqueue([{ type: "DamageDealt", data: { source_id: 20, target: { Object: 11 }, amount: 3, is_combat: false } }]);
    fireEvent.load(document.querySelector('img[src^="Air Elemental.png"]')!);
    await advance(1);
    await runFrames(frames); // starts both clocks
    // The next frame comes after the struck copy would have finished.
    await advance(DAMAGE_CAUSE_IMPACT_MS + 900);
    expect(painted("-3")).toEqual({ floats: 0, pops: 0 });
    drawnStrikes.length = 0;
    await runFrames(frames);
    expect(drawnStrikes).toEqual([{ ring: true, copy: true, push: 0 }]);
    expect(painted("-3")).toEqual({ floats: 1, pops: 0 });
    await advance(100);
    await runFrames(frames);
    expect(drawnStrikes.at(-1)).toMatchObject({ copy: true });
    expect(drawnStrikes.at(-1)!.push).toBeGreaterThan(0);
    expect(painted("-3")).toEqual({ floats: 1, pops: 0 });
  });
});
