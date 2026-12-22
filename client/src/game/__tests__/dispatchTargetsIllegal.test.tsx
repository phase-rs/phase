import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, GameState } from "../../adapter/types.ts";
import { nextSnapshotSeq } from "../../adapter/types.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import {
  getTargetsIllegalCuesSnapshot,
  holdTargetsIllegal,
  resetTargetsIllegalCues,
  targetsIllegalHoldFor,
} from "../../animation/targetsIllegalCues.ts";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildStackEntry } from "../../test/factories/gameStateFactory.ts";
import { resetStackThroughput } from "../../utils/stackThroughput.ts";
import { abandonPendingDispatches, dispatchAction, processRemoteUpdate } from "../dispatch.ts";

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => false,
}));
vi.mock("../../components/animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../components/animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../components/animation/CastArcAnimation.tsx", () => ({
  CastArcAnimation: () => null,
  BoardFlightStill: () => null,
}));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../components/animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});

const BOLT = 70;
const PASS: GameAction = { type: "PassPriority" };
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

const boltStack = buildGameObject({
  id: BOLT, card_id: 70, name: "Lightning Bolt", zone: "Stack",
  owner: 0, controller: 0, display_visible_to_viewer: true,
});
const boltGraveyard = { ...boltStack, zone: "Graveyard" as const };
const boltEntry = buildStackEntry({
  id: BOLT,
  source_id: BOLT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [{ Object: 150 }] } } },
});

const exit: GameEvent = { type: "ZoneChanged", data: { object_id: BOLT, from: "Stack", to: "Graveyard" } };
const report: GameEvent = { type: "StackResolved", data: { object_id: BOLT, outcome: "AllTargetsIllegal" } };

function states(): { pre: GameState; post: GameState } {
  return {
    pre: buildGameState({ objects: buildObjectMap(boltStack), stack: [boltEntry] }),
    post: buildGameState({ objects: buildObjectMap(boltGraveyard), stack: [] }),
  };
}

function mountStackEntry(): void {
  const entry = document.createElement("div");
  entry.setAttribute("data-stack-entry", String(BOLT));
  entry.getBoundingClientRect = () => new DOMRect(100, 100, 80, 120);
  document.body.append(entry);
}

function resetAll(): void {
  cleanup();
  abandonPendingDispatches();
  cancelPresentationTails();
  resetTargetsIllegalCues();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  document.body.replaceChildren();
  resetStackThroughput();
}

beforeEach(() => {
  vi.useFakeTimers();
  resetAll();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
  });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
});

afterEach(() => {
  resetAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function expectCommitAt(events: GameEvent[], ms: number): Promise<void> {
  const { pre, post } = states();
  mountStackEntry();
  useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: 0 });
  const view = render(<AnimationOverlay containerRef={containerRef} />);
  let run!: Promise<void>;
  await act(async () => {
    run = processRemoteUpdate({ state: post, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() }, events, []);
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  await act(async () => { await vi.advanceTimersByTimeAsync(ms - 1); });
  expect(useGameStore.getState().gameState, `not committed at ${ms - 1} ms`).toBe(pre);
  await act(async () => {
    await vi.advanceTimersByTimeAsync(1);
    for (let i = 0; i < 10; i++) await Promise.resolve();
  });
  expect(useGameStore.getState().gameState, `committed at ${ms} ms`).toBe(post);
  await act(async () => { await run; });
  view.unmount();
  resetAll();
}

describe("all-targets-illegal reports add no wait", () => {
  it("commits at the same fake-timer time with a fizzled spell report as without it", async () => {
    await expectCommitAt([exit], 400);
    await expectCommitAt([exit, report], 400);
  });

  it("applies a pass dispatched while the hold is live", async () => {
    const { pre, post } = states();
    mountStackEntry();
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: 0 });
    const view = render(<AnimationOverlay containerRef={containerRef} />);
    let run: Promise<void> | undefined;
    let passRun: Promise<void> | undefined;
    try {
      await act(async () => {
        run = processRemoteUpdate({ state: post, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() }, [exit, report], []);
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
        await vi.advanceTimersByTimeAsync(400);
        for (let i = 0; i < 10; i++) await Promise.resolve();
      });

      const passSeq = nextSnapshotSeq();
      const submitAction = vi.fn().mockResolvedValue({ events: [] });
      const adapter = buildEngineAdapterMock(post, {
        submitAction,
        getSnapshot: vi.fn().mockResolvedValue({
          state: post,
          legalResult: buildLegalActionsResult(),
          seq: passSeq,
        }),
      });
      useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [], waitingFor: null });
      await act(async () => {
        passRun = dispatchAction(PASS, 0);
        await vi.advanceTimersByTimeAsync(0);
        for (let i = 0; i < 10; i++) await Promise.resolve();
      });

      expect(submitAction, "the pass was submitted").toHaveBeenCalledExactlyOnceWith(PASS, 0);
      expect(useGameStore.getState().lastCommittedSeq, "the pass result committed").toBe(passSeq);
      expect(useGameStore.getState().gameState, "the committed board is the result").toBe(post);
      expect(targetsIllegalHoldFor(BOLT), "the hold is still live after the pass").toBeDefined();
    } finally {
      // Settle everything without waiting on either promise before the
      // assertions above, also when one of them throws.
      abandonPendingDispatches();
      await act(async () => {
        for (let i = 0; i < 10; i++) await Promise.resolve();
        await vi.advanceTimersByTimeAsync(0);
      });
      await Promise.allSettled([run, passRun].filter((pending): pending is Promise<void> => pending !== undefined));
      view.unmount();
      resetAll();
    }
  });
});

describe("ending the hold on the player's own stack-changing action", () => {
  function seedAction(pre: GameState, post: GameState, aiSeatIds: number[] = [], stale = false) {
    const seq = nextSnapshotSeq();
    const submitAction = vi.fn().mockResolvedValue({ events: [], ...(stale ? { stale: true } : {}) });
    const adapter = buildEngineAdapterMock(pre, {
      submitAction,
      getSnapshot: vi.fn().mockResolvedValue({ state: post, legalResult: buildLegalActionsResult(), seq }),
    });
    useGameStore.setState({
      adapter,
      gameState: pre,
      waitingFor: null,
      gameMode: "ai",
      aiSeatIds,
      lastCommittedSeq: 0,
    });
    return submitAction;
  }

  function changedStates(): { pre: GameState; post: GameState } {
    const pre = buildGameState({ objects: buildObjectMap(boltStack), stack: [boltEntry] });
    const post = buildGameState({ objects: buildObjectMap(boltGraveyard), stack: [] });
    return { pre, post };
  }

  it("ends the hold before the action's steps are normalized and played", async () => {
    const { pre, post } = changedStates();
    const submitAction = seedAction(pre, post);
    const hold = holdTargetsIllegal(BOLT, 1)!;
    const ended = vi.fn();
    hold.whenEnded(ended);

    await act(async () => { await dispatchAction(PASS, 0); });

    expect(submitAction).toHaveBeenCalledOnce();
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(ended).toHaveBeenCalledExactlyOnceWith("left");
  });

  it("keeps the hold for a pass that does not change the stack", async () => {
    const { pre } = changedStates();
    const same = buildGameState({ objects: buildObjectMap(boltStack), stack: [boltEntry] });
    seedAction(pre, same);
    holdTargetsIllegal(BOLT, 1)!;

    await act(async () => { await dispatchAction(PASS, 0); });

    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
  });

  it("keeps the hold for an automated pass and for an AI seat's action", async () => {
    const { pre, post } = changedStates();
    seedAction(pre, post);
    holdTargetsIllegal(BOLT, 1)!;

    await act(async () => { await dispatchAction(PASS, 0, { automated: true }); });
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();

    seedAction(pre, post, [1]);
    await act(async () => { await dispatchAction(PASS, 1); });
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
  });

  it("keeps the hold for a remote update and for a stale result", async () => {
    const { pre, post } = changedStates();
    holdTargetsIllegal(BOLT, 1)!;
    useGameStore.setState({ gameState: pre, waitingFor: null, lastCommittedSeq: 0 });

    await act(async () => {
      await processRemoteUpdate({ state: post, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() }, [], []);
    });
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();

    seedAction(pre, post, [], true);
    await act(async () => { await dispatchAction(PASS, 0); });
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
  });
});
