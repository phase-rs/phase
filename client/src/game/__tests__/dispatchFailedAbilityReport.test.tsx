import type { CSSProperties, ReactNode, RefObject } from "react";
import { act } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render } from "@testing-library/react";

// Motion caches the media-query listener and captures RAF. Install both before
// imports; keep the real JS driver instead of Happy DOM's WAAPI.
const browser = vi.hoisted(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "performance", "requestAnimationFrame", "cancelAnimationFrame"],
  });
  const matchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: vi.fn((query: string) => ({
      get matches() { return query === "(prefers-reduced-motion)" && false; },
      media: query,
      addEventListener: (_type: string, _listener: () => void) => {},
      removeEventListener: (_type: string, _listener: () => void) => {},
      addListener: (_listener: () => void) => {},
      removeListener: (_listener: () => void) => {},
    })),
  });
  const animate = Object.getOwnPropertyDescriptor(Element.prototype, "animate");
  const htmlAnimate = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
  Reflect.deleteProperty(Element.prototype, "animate");
  Reflect.deleteProperty(HTMLElement.prototype, "animate");
  return { animate, htmlAnimate, matchMedia };
});

import type {
  GameAction, GameEvent, GameState, StackEntryDisplay, StackTargetDisplay, TargetRef,
} from "../../adapter/types.ts";
import { HIDDEN_CARD_NAME, nextSnapshotSeq } from "../../adapter/types.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import {
  clearTargetsIllegalCues,
  getTargetsIllegalCuesSnapshot,
  resetTargetsIllegalCues,
  subscribeTargetsIllegalCues,
  targetsIllegalHoldFor,
} from "../../animation/targetsIllegalCues.ts";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import { StackDisplay } from "../../components/stack/StackDisplay.tsx";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildStackEntry } from "../../test/factories/gameStateFactory.ts";
import { resetStackThroughput } from "../../utils/stackThroughput.ts";
import { abandonPendingDispatches, dispatchAction, processRemoteUpdate } from "../dispatch.ts";

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return {
    ...actual,
    useReducedMotion: () => false,
    AnimatePresence: ({ children }: { children: ReactNode }) => <>{children}</>,
  };
});
vi.mock("../../components/flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children, style }: { children: ReactNode; style?: CSSProperties }) => (
    <div data-testid="stack-widget" data-flex-zone="stackPanel" style={style}>{children}</div>
  ),
}));
vi.mock("../../components/animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../components/animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../components/animation/CastArcAnimation.tsx", () => ({
  CastArcAnimation: () => null,
  BoardFlightStill: () => null,
}));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));
vi.mock("../../hooks/useLocalizedCardContent.ts", () => ({ useLocalizedCardContent: () => null }));
vi.mock("../../components/animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});

const SORCERER_OBJECT = 7;
const OTHER_OBJECT = 8;
const ABILITY_ENTRY = 120;
const OTHER_ENTRY = 130;
const PASS: GameAction = { type: "PassPriority" };
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const PASS_TEXT = "{T}: This creature deals 1 damage to any target.";

const sorcerer = buildGameObject({
  id: SORCERER_OBJECT,
  card_id: 701,
  name: "Prodigal Sorcerer",
  zone: "Battlefield",
  owner: 0,
  controller: 0,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
});
const otherCard = buildGameObject({
  id: OTHER_OBJECT,
  card_id: 702,
  name: "Lightning Bolt",
  zone: "Stack",
  owner: 0,
  controller: 0,
  display_visible_to_viewer: true,
});
const abilityEntry = buildStackEntry({
  id: ABILITY_ENTRY,
  source_id: SORCERER_OBJECT,
  controller: 0,
  kind: {
    type: "ActivatedAbility",
    data: {
      source_id: SORCERER_OBJECT,
      ability: { targets: [{ Object: 150 }], description: PASS_TEXT },
    },
  },
});
const otherEntry = buildStackEntry({
  id: OTHER_ENTRY,
  source_id: OTHER_OBJECT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 702, ability: { targets: [{ Player: 1 }] } } },
});
const reportEvent: GameEvent = {
  type: "StackResolved",
  data: { object_id: ABILITY_ENTRY, outcome: "AllTargetsIllegal" },
};

const abilityDetails: StackEntryDisplay = {
  source_name: "Prodigal Sorcerer",
  kind_label: "Activated",
  ability_kind: { type: "Activated", data: {} },
  ability_description: PASS_TEXT,
};
const otherDetails: StackEntryDisplay = {
  source_name: "Lightning Bolt",
  kind_label: "Spell",
};

function states(under: boolean): { pre: GameState; post: GameState } {
  const objects = under ? [sorcerer, otherCard] : [sorcerer];
  const preDetails = under
    ? { [String(ABILITY_ENTRY)]: abilityDetails, [String(OTHER_ENTRY)]: otherDetails }
    : { [String(ABILITY_ENTRY)]: abilityDetails };
  const postDetails = under ? { [String(OTHER_ENTRY)]: otherDetails } : {};
  return {
    pre: buildGameState({
      objects: buildObjectMap(...objects),
      stack: under ? [otherEntry, abilityEntry] : [abilityEntry],
      derived: { stack_entry_details: preDetails },
    }),
    post: buildGameState({
      objects: buildObjectMap(...objects),
      stack: under ? [otherEntry] : [],
      derived: { stack_entry_details: postDetails },
    }),
  };
}

function stackRow(id: number): HTMLElement | null {
  return document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`);
}

function greyFilter(id: number): string | undefined {
  return stackRow(id)?.querySelector<HTMLElement>("div.overflow-hidden")?.style.filter;
}

function resetAll(): void {
  cleanup();
  abandonPendingDispatches();
  cancelPresentationTails();
  resetTargetsIllegalCues();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  useUiStore.setState(useUiStore.getInitialState());
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  document.body.replaceChildren();
  resetStackThroughput();
}

async function flushMicrotasks(times = 20): Promise<void> {
  for (let i = 0; i < times; i++) await Promise.resolve();
}

beforeEach(() => {
  resetAll();
  usePreferencesStore.setState({
    ...usePreferencesStore.getInitialState(),
    cardAnimationStyle: "classic",
    vfxQuality: "minimal",
    animationSpeedMultiplier: 1,
    showOwnerPrintings: false,
  });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
  const originalRect = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.hasAttribute("data-stack-entry") || this.hasAttribute("data-grouped-ids")) {
      return new DOMRect(100, 100, 112, 156);
    }
    if (this.getAttribute("data-testid") === "stack-panel") {
      return new DOMRect(200, 80, 240, 400);
    }
    return originalRect.call(this);
  });
});

afterEach(() => {
  resetAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

afterAll(() => {
  vi.useRealTimers();
  if (browser.matchMedia) Object.defineProperty(window, "matchMedia", browser.matchMedia);
  else Reflect.deleteProperty(window, "matchMedia");
  if (browser.animate) Object.defineProperty(Element.prototype, "animate", browser.animate);
  else Reflect.deleteProperty(Element.prototype, "animate");
  if (browser.htmlAnimate) Object.defineProperty(HTMLElement.prototype, "animate", browser.htmlAnimate);
  else Reflect.deleteProperty(HTMLElement.prototype, "animate");
});

type RunPath = "local" | "remote";

const animatedEvent: GameEvent = { type: "TokenCreated", data: { object_id: 99, name: "Squirrel", source_id: 1 } };

interface RunRecord {
  /** Fake-clock ms from starting the batch until gameState committed. */
  commitMs: number;
  /** Timer callbacks that ran before the commit. */
  timers: number;
  /** requestAnimationFrame callbacks that ran before the commit. */
  frames: number;
}

async function runScenario({
  path,
  under,
  withReport,
  other,
  interrupt,
}: {
  path: RunPath;
  under: boolean;
  withReport: boolean;
  /** An animated event resolved in the same batch, before or after the report. */
  other?: "before" | "after";
  /** Runs while the batch's animated event plays; the report must then never show. */
  interrupt?: () => void;
}): Promise<RunRecord> {
  resetAll();
  const { pre, post } = states(under);
  const seq = nextSnapshotSeq();
  const events = [
    ...(other === "before" ? [animatedEvent] : []),
    ...(withReport ? [reportEvent] : []),
    ...(other === "after" ? [animatedEvent] : []),
  ];
  const adapter = path === "local"
    ? buildEngineAdapterMock(pre, {
        submitAction: vi.fn().mockResolvedValue({ events }),
        getSnapshot: vi.fn().mockResolvedValue({
          state: post,
          legalResult: buildLegalActionsResult(),
          seq,
        }),
      })
    : null;
  useGameStore.setState({
    adapter,
    gameMode: "ai",
    aiSeatIds: [],
    gameState: pre,
    waitingFor: null,
    lastCommittedSeq: 0,
    pendingUndoId: null,
    eventHistory: [],
    events: [],
    logHistory: [],
    nextLogSeq: 0,
  });

  let view: ReturnType<typeof render> | undefined;
  let run: Promise<void> | undefined;
  let restoreTimers: (() => void) | undefined;
  let unsubscribeCue: (() => void) | undefined;
  let unsubscribeCommit: (() => void) | undefined;
  try {
    view = render(
      <>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
        <AnimationOverlay containerRef={containerRef} />
      </>,
    );
    // Let StackDisplay's entrance settle; it is not part of this batch.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1000);
      await flushMicrotasks();
    });
    expect(stackRow(ABILITY_ENTRY), "ability card is on the stack before the batch").not.toBeNull();

    const savedSetTimeout = globalThis.setTimeout as unknown as (
      handler: (...args: unknown[]) => void,
      timeout?: number,
    ) => number;
    const savedRaf = globalThis.requestAnimationFrame;
    let timerRuns = 0;
    let frameRuns = 0;
    globalThis.setTimeout = ((handler: TimerHandler, timeout?: number, ...args: unknown[]) => {
      if (typeof handler !== "function") {
        return savedSetTimeout(handler as unknown as (...rest: unknown[]) => void, timeout);
      }
      return savedSetTimeout(() => {
        timerRuns += 1;
        (handler as (...rest: unknown[]) => void)(...args);
      }, timeout);
    }) as unknown as typeof setTimeout;
    globalThis.requestAnimationFrame = ((callback: FrameRequestCallback) => savedRaf((time: number) => {
      frameRuns += 1;
      callback(time);
    })) as typeof requestAnimationFrame;
    restoreTimers = () => {
      globalThis.setTimeout = savedSetTimeout as unknown as typeof setTimeout;
      globalThis.requestAnimationFrame = savedRaf;
    };

    let presentedAt: number | undefined;
    unsubscribeCue = subscribeTargetsIllegalCues(() => {
      if (presentedAt === undefined && getTargetsIllegalCuesSnapshot().some(
        (cue) => cue.mode === "slot" && cue.objectId === ABILITY_ENTRY,
      )) {
        presentedAt = performance.now();
      }
    });
    let commit: { at: number; timers: number; frames: number } | undefined;
    unsubscribeCommit = useGameStore.subscribe((state, previous) => {
      if (commit === undefined && state.lastCommittedSeq === seq && previous.lastCommittedSeq !== seq) {
        commit = { at: performance.now(), timers: timerRuns, frames: frameRuns };
      }
    });
    const startedAt = performance.now();
    await act(async () => {
      run = path === "local"
        ? dispatchAction(PASS, 0)
        : processRemoteUpdate({ state: post, legalResult: buildLegalActionsResult(), seq }, events, []);
      await flushMicrotasks();
    });
    if (interrupt) {
      expect(commit, "the animated event is still playing").toBeUndefined();
      act(interrupt);
      for (let tick = 0; tick < 150; tick++) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(16);
          await flushMicrotasks();
        });
      }
      expect(useAnimationStore.getState().activeStep, "the animated event has finished").toBeNull();
      expect(presentedAt, "no grey card after the interruption").toBeUndefined();
      return { commitMs: 0, timers: 0, frames: 0 };
    }
    let frameTicks = 0;
    while (!commit && frameTicks < (other ? 200 : 4)) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(16);
        await flushMicrotasks();
      });
      frameTicks += 1;
    }
    expect(commit, `gameState had not committed after ${frameTicks} frames`).toBeDefined();
    const committed = commit!;
    const record: RunRecord = {
      commitMs: committed.at - startedAt,
      timers: committed.timers,
      frames: committed.frames,
    };

    if (withReport) {
      await act(async () => { await flushMicrotasks(); });
      expect(stackRow(ABILITY_ENTRY), "held grey card is on screen after the commit").not.toBeNull();
      expect(greyFilter(ABILITY_ENTRY), "the held card is grey").toBe("grayscale(1) brightness(0.72)");
      expect(presentedAt, "the hold cue started").toBeTypeOf("number");
      const elapsed = performance.now() - presentedAt!;
      expect(elapsed, "inspecting the card consumed no hold time").toBeLessThan(450);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(449 - elapsed);
        await flushMicrotasks();
      });
      expect(stackRow(ABILITY_ENTRY), "the grey card is still shown at 449 ms").not.toBeNull();
      expect(greyFilter(ABILITY_ENTRY)).toBe("grayscale(1) brightness(0.72)");
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1);
        await flushMicrotasks();
      });
      expect(stackRow(ABILITY_ENTRY), "the grey card is gone at 450 ms").toBeNull();
      expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
      if (under) expect(stackRow(OTHER_ENTRY), "the entry under it stays live").not.toBeNull();
    } else {
      expect(stackRow(ABILITY_ENTRY), "the failed ability left the stack").toBeNull();
      expect(targetsIllegalHoldFor(ABILITY_ENTRY)).toBeUndefined();
      if (under) expect(stackRow(OTHER_ENTRY)).not.toBeNull();
    }
    return record;
  } finally {
    restoreTimers?.();
    unsubscribeCue?.();
    unsubscribeCommit?.();
    abandonPendingDispatches();
    await act(async () => {
      await flushMicrotasks(10);
      await vi.advanceTimersByTimeAsync(0);
    });
    if (run) await Promise.allSettled([run]);
    view?.unmount();
    resetAll();
  }
}

describe("a failed ability's report does not delay the commit", () => {
  it.each([
    { label: "alone on the stack", under: false },
    { label: "with another entry under it", under: true },
  ])("commits within one frame and holds the grey card for 450 ms ($label)", async ({ under }) => {
    for (const path of ["local", "remote"] as const) {
      const baseline = await runScenario({ path, under, withReport: false });
      const reported = await runScenario({ path, under, withReport: true });
      const summary = `${path}: with report ${reported.commitMs} ms (${reported.timers} timers, ${reported.frames} frames) vs without ${baseline.commitMs} ms (${baseline.timers} timers, ${baseline.frames} frames)`;
      expect(reported.commitMs, summary).toBeLessThanOrEqual(baseline.commitMs + 16);
      expect(reported.timers, summary).toBe(baseline.timers);
      expect(reported.frames, summary).toBe(baseline.frames);
    }
  });

  it.each([
    { cause: "an undo", interrupt: () => useGameStore.setState({ pendingUndoId: 1 }) },
    { cause: "a takeback", interrupt: () => useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1 })) },
    { cause: "a lost connection", interrupt: clearTargetsIllegalCues },
  ])("shows no grey card when $cause comes before it", async ({ interrupt }) => {
    for (const path of ["local", "remote"] as const) {
      await runScenario({ path, under: true, withReport: true, other: "before", interrupt });
    }
  });

  it.each(["before", "after"] as const)("adds no beat when an animated event comes %s it in the batch", async (other) => {
    for (const path of ["local", "remote"] as const) {
      const baseline = await runScenario({ path, under: true, withReport: false, other });
      const reported = await runScenario({ path, under: true, withReport: true, other });
      const summary = `${path}: with report ${reported.commitMs} ms (${reported.timers} timers) vs without ${baseline.commitMs} ms (${baseline.timers} timers)`;
      expect(baseline.commitMs, "the other event holds the commit").toBeGreaterThan(16);
      expect(reported.commitMs, summary).toBe(baseline.commitMs);
      expect(reported.timers, summary).toBe(baseline.timers);
    }
  });
});

describe("a failed spell above another spell", () => {
  // The engine's own events and boards for two Lightning Bolts ("Lightning Bolt
  // deals 3 damage to any target."): one at the opponent, one above it at
  // Grizzly Bears that Unsummon has just returned to their owner's hand.
  const LIVE = 139;
  const FAILED = 140;
  const BEARS = 150;
  const bolt = (id: number) => buildGameObject({
    id, card_id: id, name: "Lightning Bolt", zone: "Stack",
    owner: 0, controller: 0, display_visible_to_viewer: true,
  });
  const boltEntry = (id: number, target: TargetRef) => buildStackEntry({
    id, source_id: id, controller: 0,
    kind: { type: "Spell", data: { card_id: id, ability: { targets: [target] } } },
  });
  const returnedBears = buildGameObject({
    id: BEARS, card_id: 0, name: HIDDEN_CARD_NAME, zone: "Hand", owner: 1, controller: 1,
    face_down: true, display_visible_to_viewer: false,
  });
  const liveTarget: TargetRef = { Player: 1 };
  const failedTarget: TargetRef = { Object: BEARS };
  const boltDetails = (target: StackTargetDisplay): StackEntryDisplay => ({
    source_name: "Lightning Bolt", kind_label: "Spell", controller: 0,
    ability_description: "Lightning Bolt deals 3 damage to any target.", targets: [target],
  });
  const liveDetails = boltDetails({ target: liveTarget, label: "Player 2" });
  const failedDetails = boltDetails({ target: failedTarget, label: HIDDEN_CARD_NAME, current: false });
  const exitEvent: GameEvent = { type: "ZoneChanged", data: { object_id: FAILED, from: "Stack", to: "Graveyard" } };
  const failure: GameEvent = { type: "StackResolved", data: { object_id: FAILED, outcome: "AllTargetsIllegal" } };

  /** Plays the exit and returns the ms from its start to the board's commit.
   *  `onFrame` runs after every 10 ms of it. */
  async function commitMs(events: GameEvent[], onFrame?: () => void): Promise<number> {
    resetAll();
    const pre = buildGameState({
      objects: buildObjectMap(bolt(LIVE), bolt(FAILED), returnedBears),
      stack: [boltEntry(LIVE, liveTarget), boltEntry(FAILED, failedTarget)],
      derived: { stack_entry_details: { [String(LIVE)]: liveDetails, [String(FAILED)]: failedDetails } },
    });
    const post = buildGameState({
      objects: buildObjectMap(bolt(LIVE), { ...bolt(FAILED), zone: "Graveyard" as const }, returnedBears),
      stack: [boltEntry(LIVE, liveTarget)],
      derived: { stack_entry_details: { [String(LIVE)]: liveDetails } },
    });
    useGameStore.setState({ gameState: pre, waitingFor: null, lastCommittedSeq: 0 });
    const view = render(
      <>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
        <AnimationOverlay containerRef={containerRef} />
      </>,
    );
    let run: Promise<void> | undefined;
    try {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1000);
        await flushMicrotasks();
      });
      const seq = nextSnapshotSeq();
      const startedAt = performance.now();
      stackRow(FAILED)!.focus();
      expect(document.activeElement).toBe(stackRow(FAILED));
      await act(async () => {
        run = processRemoteUpdate({ state: post, legalResult: buildLegalActionsResult(), seq }, events, []);
        await flushMicrotasks();
      });
      expect(stackRow(FAILED), "the failed Bolt still names the target it lost").toHaveTextContent(HIDDEN_CARD_NAME);
      onFrame?.();
      while (useGameStore.getState().lastCommittedSeq !== seq && performance.now() - startedAt < 2000) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(10);
          await flushMicrotasks();
        });
        onFrame?.();
      }
      expect(useGameStore.getState().lastCommittedSeq).toBe(seq);
      return performance.now() - startedAt;
    } finally {
      abandonPendingDispatches();
      await act(async () => {
        await flushMicrotasks(10);
        await vi.advanceTimersByTimeAsync(0);
      });
      if (run) await Promise.allSettled([run]);
      view.unmount();
      resetAll();
    }
  }

  it("rejects pointer and focus from its first grey frame, and commits on the same schedule", async () => {
    const without = await commitMs([exitEvent]);
    expect(without, "the exit and the pile's slide come before the commit").toBeGreaterThanOrEqual(400);

    let greyFrames = 0;
    const withFailure = await commitMs([exitEvent, failure], () => {
      const card = stackRow(FAILED);
      // The step that greys the card may start one tick after the update.
      if (greyFrames === 0 && greyFilter(FAILED) === "") return;
      expect(greyFilter(FAILED)).toBe("grayscale(1) brightness(0.72)");
      expect(card).toHaveAttribute("inert");
      expect(card!.style.pointerEvents).toBe("none");
      expect(card!.contains(document.activeElement)).toBe(false);
      expect(stackRow(LIVE)).not.toHaveAttribute("inert");
      greyFrames += 1;
    });
    expect(withFailure).toBe(without);
    expect(greyFrames, "the card was grey through the exit").toBeGreaterThan(without / 10 - 2);
  });
});
