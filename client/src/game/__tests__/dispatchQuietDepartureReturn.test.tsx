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
  PlayerId,
  StackEntry,
} from "../../adapter/types.ts";
import { nextSnapshotSeq } from "../../adapter/types.ts";
import { normalizeEvents } from "../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import { QUIET_REMOVAL_BOX_MS } from "../../animation/quietRemoval.ts";
import { DEFAULT_DURATION, EVENT_DURATIONS } from "../../animation/types.ts";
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
import { buildLegalActionsResult, buildStackEntry, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { abandonPendingDispatches, dispatchAction, isDispatchIdle } from "../dispatch.ts";

const gl = vi.hoisted(() => ({ constructed: 0 }));

// The board counts as quiet throughout, so the layer's warm-up needs no wait.
vi.mock("../../components/animation/cardVfx/quietTurns.ts", async () => {
  const { instantQuietTurns } = await import("../../test/helpers/cardVfxWarmUp.ts");
  return { createQuietTurns: instantQuietTurns };
});
vi.mock("three", async (importOriginal) => {
  const three = await importOriginal<typeof Three>();
  const { fakeWarmUpGl } = await import("../../test/helpers/cardVfxWarmUp.ts");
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
    readonly info = { programs: null };
    getContext() {
      return fakeWarmUpGl();
    }
    compile() {}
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
const FLICKERWISP = 8;
const CARD_W = 63;
const CARD_H = 88;
const ANCHOR_LEFT = 300;
const ANCHOR_TOP = 200;

// Flickerwisp: "Flying. When this creature enters, exile another target
// permanent. Return that card to the battlefield under its owner's control at
// the beginning of the next end step." Its enters trigger exiles Llanowar
// Elves, the only other permanent. At the beginning of the next End step the
// delayed ability triggers, and it returns that card when it resolves. Player 0
// cast Flickerwisp in their second main phase. The snapshots, and the events
// that take animation time, are scripted through the adapter; the dispatch
// pipeline, event normalizer, director, stores and CardVfxLayer are real.
//
// CR 117.4: once both players pass in succession, the top of the stack
// resolves or, if the stack is empty, the phase or step ends. Every action here
// is such a pass.
const PASS: GameAction = { type: "PassPriority" };

function flickerwispTrigger(id: number, description: string): StackEntry {
  return buildStackEntry({
    id,
    source_id: FLICKERWISP,
    controller: 0,
    kind: {
      type: "TriggeredAbility",
      data: { source_id: FLICKERWISP, ability: { targets: [{ Object: ELVES }] }, description },
    },
  });
}
const ENTERS_EXILE = flickerwispTrigger(9, "Exile another target permanent.");
const DELAYED_RETURN = flickerwispTrigger(10, "Return that card to the battlefield under its owner's control.");

/** Llanowar Elves in `zone` with the given incarnation. */
function llanowar(zone: "Battlefield" | "Exile", incarnation: number): GameObject {
  return gameObjectFactory.creature(1, 1).withId(ELVES).named("Llanowar Elves").params({
    zone,
    entered_battlefield_turn: zone === "Battlefield" ? 1 : null,
    display_visible_to_viewer: true,
    incarnation,
  }).build();
}

/** The engine reports each finished instruction of a resolving ability. */
function finished(kind: "ChangeZone" | "CreateDelayedTrigger"): GameEvent {
  return { type: "EffectResolved", data: { kind, source_id: FLICKERWISP } };
}

/** Let one queued animation step play out. */
async function playStep(durationMs: number): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(durationMs + 1);
  });
}

/** Player 0's turn. Player 1 has priority only after player 0 has passed. */
function stateWith(elves: GameObject, phase: Phase, priority: 0 | 1, ...stack: StackEntry[]): GameState {
  const flickerwisp = gameObjectFactory.creature(3, 1).withId(FLICKERWISP).named("Flickerwisp").build();
  return gameStateFactory
    .withPlayers({ id: 0, hand: [], library: [], graveyard: [] }, 1)
    // In order of arrival: the Elves are back after Flickerwisp in the End step.
    .withObjects(...(phase === "End" ? [flickerwisp, elves] : [elves, flickerwisp]))
    .withStack(...stack)
    .activePlayer(0)
    .inPhase(phase)
    .priority(priority)
    .params({
      priority_player: priority,
      priority_pass_count: priority,
      exile: elves.zone === "Exile" ? [ELVES] : [],
      // The delayed ability takes its ID when the End step begins.
      next_object_id: phase === "End" ? DELAYED_RETURN.id + 1 : DELAYED_RETURN.id,
    })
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
    const legal = buildLegalActionsResult({ actions: [] });
    // Player 0 has passed with the enters trigger on the stack.
    const before = stateWith(llanowar("Battlefield", 4), "PostCombatMain", 1, ENTERS_EXILE);
    // CR 400.7: each zone change makes a new object, so the engine bumps the incarnation.
    const exiled = stateWith(llanowar("Exile", 5), "PostCombatMain", 0);
    // The passes between the exile and the one that resolves the return.
    const passes: { player: PlayerId; events: GameEvent[]; state: GameState; seq: number }[] = [
      { player: 0, events: [], state: stateWith(llanowar("Exile", 5), "PostCombatMain", 1), seq: nextSnapshotSeq() },
      {
        player: 1,
        events: [{ type: "PhaseChanged", data: { phase: "End" } }],
        state: stateWith(llanowar("Exile", 5), "End", 0, DELAYED_RETURN),
        seq: nextSnapshotSeq(),
      },
      { player: 0, events: [], state: stateWith(llanowar("Exile", 5), "End", 1, DELAYED_RETURN), seq: nextSnapshotSeq() },
    ];
    const returned = stateWith(llanowar("Battlefield", 6), "End", 0);
    const seqReturn = nextSnapshotSeq();
    const exileEvent: GameEvent = {
      type: "ZoneChanged",
      data: { object_id: ELVES, from: "Battlefield", to: "Exile" },
    };
    const returnEvent: GameEvent = {
      type: "ZoneChanged",
      data: { object_id: ELVES, from: "Exile", to: "Battlefield" },
    };
    const submitAction = vi.fn<EngineAdapter["submitAction"]>()
      .mockResolvedValueOnce({ events: [exileEvent, finished("ChangeZone"), finished("CreateDelayedTrigger")] });
    for (const { events } of passes) submitAction.mockResolvedValueOnce({ events });
    submitAction.mockResolvedValueOnce({ events: [returnEvent, finished("ChangeZone")] });
    const getSnapshot = vi.fn<EngineAdapter["getSnapshot"]>()
      .mockResolvedValueOnce({ state: exiled, legalResult: legal, seq: seqExile });
    for (const { state, seq } of passes) getSnapshot.mockResolvedValueOnce({ state, legalResult: legal, seq });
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
      aiSeatIds: [1],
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

    // Load the back image so the real layer initializes to "ready", and present
    // one non-visual effect.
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

    // (1)+(2) Player 1's pass resolves Flickerwisp's enters trigger, which
    // exiles Llanowar Elves through the REAL dispatchAction.
    // cardVfxReady makes dispatch ask normalizeEvents for the "webgl" quiet
    // removal presentation. A Battlefield->Exile quiet removal registers no
    // landing, so once its 400 ms step and the two steps for the finished
    // instructions end, director.play resolves, the snapshot commits, and
    // dispatch calls commitPresentationTail while the dissolve's own tail and
    // Battlefield veil are still live.
    let first!: Promise<void>;
    await act(async () => {
      first = dispatchAction(PASS, 1);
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

    for (const stepMs of [QUIET_REMOVAL_BOX_MS, DEFAULT_DURATION, DEFAULT_DURATION]) {
      expect(useGameStore.getState().lastCommittedSeq).toBe(0);
      await playStep(stepMs);
    }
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

    // Both players pass on to the End step, where the delayed return goes on
    // the stack, and player 0 passes again. The card is still in exile, so the
    // departure keeps playing and keeps the Battlefield veiled.
    for (const { player, seq } of passes) {
      await act(async () => {
        await dispatchAction(PASS, player);
      });
      expect(useGameStore.getState().lastCommittedSeq).toBe(seq);
    }
    expect(dissolve?.cancelled?.()).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Battlefield")).toBe(true);

    // (3)+(4) Player 1's pass resolves Flickerwisp's delayed trigger, which
    // returns the exiled Elves with a new incarnation through the
    // REAL dispatchAction while the first departure is still playing.
    let second!: Promise<void>;
    await act(async () => {
      second = dispatchAction(PASS, 1);
      await vi.advanceTimersByTimeAsync(0);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    for (const stepMs of [EVENT_DURATIONS.ZoneChanged ?? DEFAULT_DURATION, DEFAULT_DURATION]) {
      // Until the return commits, the old departure plays on and holds the veil,
      // so only that commit can release it.
      expect(useGameStore.getState().lastCommittedSeq).toBe(passes[passes.length - 1].seq);
      expect(dissolve?.cancelled?.()).toBe(false);
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Battlefield")).toBe(true);
      await playStep(stepMs);
    }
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
    expect(submitAction).toHaveBeenCalledTimes(passes.length + 2);

    // Negative control: if cancelLaterReturnedQuietRemoval in
    // src/animation/presenters/quietRemovalVeil.ts is disabled, the first
    // departure never sees this later commit. At this point its dissolve has
    // not reached its natural end, so it still holds the Battlefield veil:
    // flightVeilCovers stays true, returnedNode.style.visibility is "hidden",
    // and dissolve.cancelled() is false — this test fails.
  });
});
