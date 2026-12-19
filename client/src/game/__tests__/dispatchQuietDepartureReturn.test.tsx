import { act, cleanup, fireEvent, render } from "@testing-library/react";
import type * as Motion from "framer-motion";
import { createRef, useLayoutEffect, useRef } from "react";
import type * as Three from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  EngineAdapter,
  GameAction,
  GameEvent,
  GameObject,
  GameState,
  Phase,
} from "../../adapter/types.ts";
import { nextSnapshotSeq } from "../../adapter/types.ts";
import { normalizeEvents } from "../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import { QUIET_REMOVAL_BOX_MS } from "../../animation/quietRemoval.ts";
import { EVENT_DURATIONS } from "../../animation/types.ts";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import type { CardVfxScene } from "../../components/animation/cardVfx/cardVfxScene.ts";
import { SCENE_EFFECT_KINDS } from "../../components/animation/cardVfx/cardVfxScene.ts";
import { useFlightVeil } from "../../hooks/useFlightVeil.ts";
import { assetKey, catalogRoot, packId } from "../../services/visualPacks/types.ts";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { abandonPendingDispatches, dispatchAction, isDispatchIdle } from "../dispatch.ts";

const gl = vi.hoisted(() => ({ constructed: 0 }));

vi.mock("three", async (importOriginal) => {
  const three = await importOriginal<typeof Three>();
  // A recording-free stand-in at the WebGLRenderer boundary: the real scene,
  // dissolve and CardVfxLayer code run on top of it.
  class FakeWebGLRenderer {
    constructor(_parameters: unknown) {
      gl.constructed += 1;
    }
    setClearColor() {}
    setSize() {}
    setPixelRatio() {}
    initTexture() {}
    compileAsync(scene: unknown) {
      return Promise.resolve(scene);
    }
    render() {}
    dispose() {}
    forceContextLoss() {}
  }
  return { ...three, WebGLRenderer: FakeWebGLRenderer };
});

const advanceFailedSource = vi.fn();
const INSTALLED_BACK = {
  kind: "installed",
  src: "back.png",
  assetKey: assetKey("asset:v1:card_back:W10"),
  packId: packId("core"),
  catalogRoot: catalogRoot("a".repeat(64)),
} as const;
// An installed source passes through `corsOnlySrc` unchanged, so the back
// loader can be found as img[src="back.png"].
const DEFAULT_BACK = { src: "back.png", isLoading: false, source: INSTALLED_BACK, advanceFailedSource };

vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((name: string) => ({
    src: `${name}.png`,
    isLoading: false,
    isRotated: false,
    isFlip: false,
  })),
  // Lazy: the factory is hoisted above DEFAULT_BACK.
  useCardBackImage: vi.fn(() => DEFAULT_BACK),
}));

const motion = vi.hoisted(() => ({ reduced: false }));

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof Motion>()),
  useReducedMotion: () => motion.reduced,
}));

const ELVES = 7;
const CARD_W = 63;
const CARD_H = 88;
const ANCHOR_LEFT = 300;
const ANCHOR_TOP = 200;

// Flickerwisp: "Flying. When this creature enters, exile another target
// permanent. Return that card to the battlefield under its owner's control at
// the beginning of the next end step." Its enters trigger exiles Llanowar
// Elves (the trigger's target was chosen through the trigger-target-selection
// prompt), and the delayed trigger returns that card at the beginning of the
// next End step. Only the resulting ZoneChanged events are scripted through
// the engine adapter; the dispatch pipeline, event normalizer, director,
// stores and CardVfxLayer are real.
//
// A priority pass that lets Flickerwisp's enters trigger resolve off the stack.
const FLICKERWISP_ETB_EXILE: GameAction = { type: "PassPriority" };
// With the stack empty, each further pass moves the turn on to the next of
// these steps. The delayed return triggers on reaching the last one.
const PASS_TO_NEXT_STEP: GameAction = { type: "PassPriority" };
const STEPS_TO_END: readonly Phase[] = ["BeginCombat", "PostCombatMain", "End"];
// A priority pass at the beginning of the next End step that lets the delayed
// return trigger resolve.
const FLICKERWISP_DELAYED_RETURN: GameAction = { type: "PassPriority" };

/** Llanowar Elves in `zone` with the given incarnation. */
function llanowar(zone: "Battlefield" | "Exile", incarnation: number): GameObject {
  return gameObjectFactory.creature(1, 1).withId(ELVES).named("Llanowar Elves").params({
    zone,
    entered_battlefield_turn: zone === "Battlefield" ? 1 : null,
    display_visible_to_viewer: true,
    incarnation,
  }).build();
}

function stateWith(elves: GameObject, phase: Phase): GameState {
  return gameStateFactory
    .withPlayers({ id: 0, hand: [], library: [], graveyard: [] }, 1)
    .withObjects(elves)
    .activePlayer(0)
    .inPhase(phase)
    .priority(0)
    .build();
}

/** Llanowar Elves' board surface: the node CardVfxLayer measures, hidden by
 *  the same `useFlightVeil` permanent surfaces use. */
function BoardElves() {
  const object = useGameStore((state) => state.gameState?.objects[ELVES]);
  const hidden = useFlightVeil(ELVES, "Battlefield");
  const surfaceRef = useRef<HTMLDivElement>(null);
  const faceRef = useRef<HTMLImageElement>(null);

  useLayoutEffect(() => {
    const surface = surfaceRef.current;
    const face = faceRef.current;
    if (!object || object.zone !== "Battlefield" || !surface || !face) return;
    Object.defineProperty(surface, "offsetWidth", { configurable: true, value: CARD_W });
    Object.defineProperty(surface, "offsetHeight", { configurable: true, value: CARD_H });
    surface.getBoundingClientRect = () => new DOMRect(ANCHOR_LEFT, ANCHOR_TOP, CARD_W, CARD_H);
    Object.defineProperty(face, "offsetWidth", { configurable: true, value: CARD_W });
    Object.defineProperty(face, "offsetHeight", { configurable: true, value: CARD_H });
    Object.defineProperty(face, "complete", { configurable: true, get: () => true });
    face.getBoundingClientRect = () => new DOMRect(ANCHOR_LEFT, ANCHOR_TOP, CARD_W, CARD_H);
  }, [object]);

  if (!object || object.zone !== "Battlefield") return null;
  return (
    <div
      ref={surfaceRef}
      data-permanent-card={ELVES}
      data-object-incarnation={String(object.incarnation ?? 0)}
      style={{ visibility: hidden ? "hidden" : "visible" }}
    >
      <img ref={faceRef} alt="" />
    </div>
  );
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  abandonPendingDispatches();
  motion.reduced = false;
  gl.constructed = 0;
  useGameStore.getState().reset();
  useAnimationStore.getState().clearQueue();
  useAnimationStore.setState({ presentationSnapshotSeq: 0, abandonedSnapshotSeq: 0, cardVfxReady: false });
  usePreferencesStore.setState({
    cardAnimationStyle: "webgl",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
    pacingMultipliers: { effects: 1, combat: 1, banners: 1 },
    battlefieldCardDisplay: "full_card",
  });
  vi.stubGlobal("WebGL2RenderingContext", class WebGL2RenderingContextStub {
    readonly kind = "WebGL2RenderingContext";
  });
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
});

afterEach(() => {
  abandonPendingDispatches();
  cancelPresentationTails();
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useAnimationStore.getState().setCardVfxReady(false);
  useGameStore.getState().reset();
  gl.constructed = 0;
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("dispatch with a quiet departure that outlives its commit", () => {
  it("shows Llanowar Elves when Flickerwisp's delayed return commits while the exile dissolve is still live", async () => {
    const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
    const seqExile = nextSnapshotSeq();
    const seqSteps = STEPS_TO_END.map(() => nextSnapshotSeq());
    const seqReturn = nextSnapshotSeq();
    const legal = buildLegalActionsResult({ actions: [] });
    const before = stateWith(llanowar("Battlefield", 4), "PreCombatMain");
    // CR 400.7: each zone change makes a new object, so the engine bumps the incarnation.
    const exiled = stateWith(llanowar("Exile", 5), "PreCombatMain");
    // The delayed trigger returns the card at the beginning of the next End step.
    const returned = stateWith(llanowar("Battlefield", 6), "End");
    const exileEvent: GameEvent = {
      type: "ZoneChanged",
      data: { object_id: ELVES, from: "Battlefield", to: "Exile" },
    };
    const returnEvent: GameEvent = {
      type: "ZoneChanged",
      data: { object_id: ELVES, from: "Exile", to: "Battlefield" },
    };
    const submitAction = vi.fn<EngineAdapter["submitAction"]>()
      .mockResolvedValueOnce({ events: [exileEvent] });
    for (const phase of STEPS_TO_END) {
      submitAction.mockResolvedValueOnce({ events: [{ type: "PhaseChanged", data: { phase } }] });
    }
    submitAction.mockResolvedValueOnce({ events: [returnEvent] });
    const getSnapshot = vi.fn<EngineAdapter["getSnapshot"]>()
      .mockResolvedValueOnce({ state: exiled, legalResult: legal, seq: seqExile });
    STEPS_TO_END.forEach((phase, index) => getSnapshot.mockResolvedValueOnce({
      state: stateWith(llanowar("Exile", 5), phase), legalResult: legal, seq: seqSteps[index],
    }));
    getSnapshot.mockResolvedValueOnce({ state: returned, legalResult: legal, seq: seqReturn });
    const adapter = buildEngineAdapterMock(before, { submitAction, getSnapshot });

    useGameStore.setState({
      adapter,
      gameId: null,
      gameMode: "ai",
      gameState: before,
      waitingFor: before.waiting_for,
      legalActions: legal.actions,
      lastCommittedSeq: 0,
      pendingUndoId: null,
      aiSeatIds: [],
      stateHistory: [],
      turnCheckpoints: [],
      events: [],
      eventHistory: [],
      logHistory: [],
      nextLogSeq: 0,
    });

    const containerRef = createRef<HTMLDivElement>();
    await act(async () => {
      render(<><BoardElves /><AnimationOverlay containerRef={containerRef} /></>);
      await vi.dynamicImportSettled();
    });
    const canvas = document.querySelector<HTMLCanvasElement>("canvas[data-card-vfx]");
    expect(canvas).not.toBeNull();
    canvas!.getBoundingClientRect = () => new DOMRect(0, 0, window.innerWidth, window.innerHeight);

    // Load the back image and present one non-visual effect so the real layer
    // initializes to "ready" (its first effect normally pays the Classic
    // fallback that starts scene init).
    const back = document.querySelector<HTMLImageElement>('img[src="back.png"]');
    expect(back).not.toBeNull();
    await act(async () => {
      fireEvent.load(back!);
    });
    const warmUpSteps = normalizeEvents([
      { type: "CounterAdded", data: { object_id: ELVES, counter_type: "+1/+1", count: 1 } },
    ]);
    expect(warmUpSteps).toHaveLength(1);
    await act(async () => {
      useAnimationStore.getState().enqueueSteps(warmUpSteps, 0);
    });
    for (let ticks = 0; ticks < 6 && !useAnimationStore.getState().cardVfxReady; ticks++) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(17);
      });
    }
    expect(useAnimationStore.getState().cardVfxReady).toBe(true);
    expect(gl.constructed).toBe(1);

    const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene | undefined;
    expect(scene).toBeDefined();
    let dissolve: Parameters<CardVfxScene["startDissolve"]>[0] | undefined;
    const startDissolve = scene!.startDissolve.bind(scene);
    vi.spyOn(scene!, "startDissolve").mockImplementation((request) => {
      dissolve = request;
      startDissolve(request);
    });

    await act(async () => {
      useAnimationStore.getState().clearQueue();
    });
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(useAnimationStore.getState().cardVfxReady).toBe(true);

    // (1)+(2) Flickerwisp's enters trigger exiles Llanowar Elves through the
    // REAL dispatchAction in PreCombatMain.
    // cardVfxReady makes dispatch ask normalizeEvents for the "webgl" quiet
    // removal presentation. A Battlefield->Exile quiet removal registers no
    // landing, so its 400 ms step ends, director.play resolves, the snapshot
    // commits, and dispatch calls commitPresentationTail while the dissolve's
    // own tail and Battlefield veil are still live.
    let first!: Promise<void>;
    await act(async () => {
      first = dispatchAction(FLICKERWISP_ETB_EXILE, 0);
      await vi.advanceTimersByTimeAsync(0);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    const face = document.querySelector<HTMLImageElement>('img[src="Llanowar Elves.png"]');
    expect(face).not.toBeNull();
    await act(async () => {
      fireEvent.load(face!);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(dissolve).toBeDefined();
    expect(useGameStore.getState().lastCommittedSeq).toBe(0);
    expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Battlefield")).toBe(true);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(QUIET_REMOVAL_BOX_MS + 1);
    });
    await act(async () => {
      await first;
    });
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(isDispatchIdle()).toBe(true);
    expect(useGameStore.getState().lastCommittedSeq).toBe(seqExile);
    expect(useGameStore.getState().gameState?.objects[ELVES]?.zone).toBe("Exile");
    // The first dispatch resolved and committed, yet the departure tail is
    // still tracked and still veiling the Battlefield it left.
    expect(dissolve?.cancelled?.()).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Battlefield")).toBe(true);

    // The player passes on to the End step. No step in between returns the card,
    // so the departure keeps playing and keeps the Battlefield veiled.
    for (const [index, phase] of STEPS_TO_END.entries()) {
      await act(async () => {
        await dispatchAction(PASS_TO_NEXT_STEP, 0);
      });
      expect(useGameStore.getState().lastCommittedSeq).toBe(seqSteps[index]);
      expect(useGameStore.getState().gameState?.phase).toBe(phase);
    }
    expect(dissolve?.cancelled?.()).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Battlefield")).toBe(true);

    // (3)+(4) At the beginning of the next End step, Flickerwisp's delayed
    // trigger returns the exiled Elves with a new incarnation through the
    // REAL dispatchAction while the first departure is still playing. Both
    // steps last 400 ms, well under the dissolve's 1.4 s arrival, so only a
    // later commit that cancels the old departure can release the veil.
    const returnStepMs = EVENT_DURATIONS.ZoneChanged ?? 400;
    expect(QUIET_REMOVAL_BOX_MS + returnStepMs).toBeLessThan(1400);
    let second!: Promise<void>;
    await act(async () => {
      second = dispatchAction(FLICKERWISP_DELAYED_RETURN, 0);
      await vi.advanceTimersByTimeAsync(0);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(returnStepMs + 1);
    });
    await act(async () => {
      await second;
      await Promise.resolve();
    });
    await act(async () => {
      await Promise.resolve();
    });

    expect(isDispatchIdle()).toBe(true);
    expect(useGameStore.getState().lastCommittedSeq).toBe(seqReturn);
    expect(useGameStore.getState().gameState?.objects[ELVES]).toMatchObject({
      zone: "Battlefield",
      incarnation: 6,
    });
    expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Battlefield")).toBe(false);
    const returnedNode = document.querySelector<HTMLElement>(
      `[data-permanent-card="${ELVES}"][data-object-incarnation="6"]`,
    );
    expect(returnedNode).not.toBeNull();
    expect(returnedNode?.style.visibility).toBe("visible");
    // The old departure's dissolve and its tracked tail were cancelled by the
    // returning commit.
    expect(dissolve?.cancelled?.()).toBe(true);
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(submitAction).toHaveBeenCalledTimes(STEPS_TO_END.length + 2);

    // Negative control: if cancelLaterReturnedQuietRemoval in
    // src/animation/presenters/quietRemovalVeil.ts is disabled, the first
    // departure never sees this later commit. At this point its dissolve is
    // still ~600 ms from its natural end, so it still holds the Battlefield
    // veil: flightVeilCovers stays true, returnedNode.style.visibility is
    // "hidden", and dissolve.cancelled() is false — this test fails.
  });
});
