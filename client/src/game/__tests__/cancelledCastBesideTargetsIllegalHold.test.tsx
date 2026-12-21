/**
 * A cancelled cast's return beside a failed spell's grey card.
 *
 * Bolt has already failed: its card left the stack and its report holds the
 * grey stack card for 450 ms. Unsummon is at its mana-payment prompt (the
 * engine keeps the card in Hand while its placeholder StackEntry is on the
 * stack), and is cancelled during Bolt's hold.
 *
 * The player's own CancelCast is checked through the real dispatchAction and
 * the engine's pending-cast shape: the placeholder stack entry is removed, so
 * the local stack-change rule ends Bolt's hold early. A cancel delivered by
 * processRemoteUpdate exercises the held-card span while the returning card is
 * pressed: the press ends only its own return flight and veil.
 */
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import type { CSSProperties, ReactNode, RefObject } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";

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
  // Motion captures requestAnimationFrame at import. Keep a dispatcher in
  // place so the per-test recorder also sees its frames.
  const fakeRequestAnimationFrame = globalThis.requestAnimationFrame;
  const fakeCancelAnimationFrame = globalThis.cancelAnimationFrame;
  const rafHook: { current: ((callback: FrameRequestCallback) => number) | null } = { current: null };
  const cafHook: { current: ((id: number) => void) | null } = { current: null };
  globalThis.requestAnimationFrame = ((callback: FrameRequestCallback) =>
    rafHook.current ? rafHook.current(callback) : fakeRequestAnimationFrame.call(globalThis, callback)
  ) as typeof requestAnimationFrame;
  globalThis.cancelAnimationFrame = ((id: number) =>
    cafHook.current ? cafHook.current(id) : fakeCancelAnimationFrame.call(globalThis, id)
  ) as typeof cancelAnimationFrame;
  return {
    animate,
    htmlAnimate,
    matchMedia,
    fakeRequestAnimationFrame,
    fakeCancelAnimationFrame,
    rafHook,
    cafHook,
  };
});

const flightLaunches = vi.hoisted(() => [] as Array<{ objectId: number; mode: string }>);

// Count one launch per mounted arc, while keeping the real Classic flight DOM.
vi.mock("../../components/animation/CastArcAnimation.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/animation/CastArcAnimation.tsx")>();
  const { createElement, useLayoutEffect } = await import("react");
  type Props = Parameters<typeof actual.CastArcAnimation>[0];
  function CountingCastArcAnimation(props: Props) {
    // The arc's props are fixed when it launches; record that mount once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    useLayoutEffect(() => {
      flightLaunches.push({ objectId: props.board.objectId, mode: props.mode });
    }, []);
    return createElement(actual.CastArcAnimation, props);
  }
  return { ...actual, CastArcAnimation: CountingCastArcAnimation };
});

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
vi.mock("../../hooks/useIsMobile.ts", () => ({ useIsMobile: () => false }));

import type { GameAction, GameEvent, GameState, StackEntryDisplay } from "../../adapter/types.ts";
import { nextSnapshotSeq } from "../../adapter/types.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import {
  getTargetsIllegalCuesSnapshot,
  resetTargetsIllegalCues,
  targetsIllegalHoldFor,
} from "../../animation/targetsIllegalCues.ts";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import { PlayerHand } from "../../components/hand/PlayerHand.tsx";
import { StackDisplay } from "../../components/stack/StackDisplay.tsx";
import { flightVeilAt, flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildLegalActionsResult,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
} from "../../test/factories/gameStateFactory.ts";
import { resetStackThroughput } from "../../utils/stackThroughput.ts";
import { abandonPendingDispatches, dispatchAction, isDispatchIdle, processRemoteUpdate } from "../dispatch.ts";

const BOLT = 70;
const UNSUMMON = 71;
const CANCEL: GameAction = { type: "CancelCast" };
const PRIMARY = { pointerId: 1, isPrimary: true, button: 0 };
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

/** Lightning Bolt — “Lightning Bolt deals 3 damage to any target.” */
const boltStack = buildGameObject({
  id: BOLT,
  card_id: 70,
  name: "Lightning Bolt",
  zone: "Stack",
  owner: 0,
  controller: 0,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
});
const boltGraveyard = { ...boltStack, zone: "Graveyard" as const };

/** Unsummon — “Return target creature to its owner's hand.” The engine keeps
 * the physical card in its origin zone (Hand) while the announced cast is at
 * its mana-payment prompt, with a placeholder StackEntry on the stack. */
const unsummonHand = buildGameObject({
  id: UNSUMMON,
  card_id: 71,
  name: "Unsummon",
  zone: "Hand",
  owner: 0,
  controller: 0,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  mana_cost: { type: "Cost", generic: 1, shards: ["Blue"] },
});

const boltEntry = buildStackEntry({
  id: BOLT,
  source_id: BOLT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [] } } },
});
const unsummonEntry = buildStackEntry({
  id: UNSUMMON,
  source_id: UNSUMMON,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 71, ability: { targets: [] } } },
});

const boltDetails: StackEntryDisplay = {
  source_name: "Lightning Bolt",
  kind_label: "Spell",
  ability_description: "Lightning Bolt deals 3 damage to any target.",
};
const unsummonDetails: StackEntryDisplay = {
  source_name: "Unsummon",
  kind_label: "Spell",
  is_pending: true,
  ability_description: "Return target creature to its owner's hand.",
};

const exitBolt: GameEvent = {
  type: "ZoneChanged",
  data: { object_id: BOLT, from: "Stack", to: "Graveyard" },
};
const boltReport: GameEvent = {
  type: "StackResolved",
  data: { object_id: BOLT, outcome: "AllTargetsIllegal" },
};
/** CR 733.1: an undone cast returns its card from the stack to its origin zone. */
const cancelled: GameEvent = {
  type: "SpellCastCancelled",
  data: { player_id: 0, object_id: UNSUMMON, returned_to: "Hand" },
};

function states(): { beforeBolt: GameState; afterBolt: GameState; afterCancel: GameState } {
  const players = () => buildPlayers([{ id: 0, hand: [UNSUMMON] }, { id: 1 }]);
  const beforeBolt = buildGameState({
    players: players(),
    objects: buildObjectMap(boltStack, unsummonHand),
    stack: [unsummonEntry, boltEntry],
    waiting_for: buildManaPaymentWaitingFor(),
    has_pending_cast: true,
    pending_cast: buildPendingCast({ object_id: UNSUMMON, card_id: 71 }),
    derived: {
      stack_entry_details: {
        [String(UNSUMMON)]: unsummonDetails,
        [String(BOLT)]: boltDetails,
      },
    },
  });
  const afterBolt = buildGameState({
    players: players(),
    objects: buildObjectMap(boltGraveyard, unsummonHand),
    stack: [unsummonEntry],
    waiting_for: buildManaPaymentWaitingFor(),
    has_pending_cast: true,
    pending_cast: buildPendingCast({ object_id: UNSUMMON, card_id: 71 }),
    derived: {
      stack_entry_details: { [String(UNSUMMON)]: unsummonDetails },
    },
  });
  const afterCancel = buildGameState({
    players: players(),
    objects: buildObjectMap(boltGraveyard, unsummonHand),
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
    has_pending_cast: false,
    derived: { stack_entry_details: {} },
  });
  return { beforeBolt, afterBolt, afterCancel };
}

class IdentityMatrix {
  a = 1; b = 0; c = 0; d = 1; e = 0; f = 0;
  m41 = 0; m42 = 0;
  scale(_x?: number, _y?: number) { return this; }
  rotate(_angle?: number) { return this; }
  multiply(_other: unknown) { return this; }
}

function greyRow(id: number): HTMLElement | null {
  return document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`);
}

function greyFilter(id: number): string | undefined {
  return greyRow(id)?.querySelector<HTMLElement>("div.overflow-hidden")?.style.filter;
}

function launchesFor(id: number): Array<{ objectId: number; mode: string }> {
  return flightLaunches.filter((launch) => launch.objectId === id);
}

async function flushMicrotasks(times = 20): Promise<void> {
  for (let i = 0; i < times; i++) await Promise.resolve();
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
  flightLaunches.length = 0;
  vi.clearAllTimers();
}

let recorder!: RequestRecorder;

beforeEach(() => {
  resetAll();
  recorder = installRequestRecorder();
  vi.stubGlobal("DOMMatrixReadOnly", IdentityMatrix);
  vi.stubGlobal("DOMMatrix", IdentityMatrix);
  usePreferencesStore.setState({
    ...usePreferencesStore.getInitialState(),
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
    cardPreviewHoverDelayMs: 0,
    showOwnerPrintings: false,
    pacingMultipliers: { effects: 1, combat: 1, banners: 1 },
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
  recorder.restore();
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

function mountPendingCastHold(): HTMLElement {
  const hold = document.createElement("div");
  hold.setAttribute("data-pending-cast-hold", String(UNSUMMON));
  hold.getBoundingClientRect = () => new DOMRect(620, 160, 100, 140);
  Object.defineProperty(hold, "offsetWidth", { value: 100 });
  Object.defineProperty(hold, "offsetHeight", { value: 140 });
  document.body.append(hold);
  return hold;
}

function mountWorld(state: GameState) {
  useGameStore.setState({
    adapter: null,
    gameMode: "ai",
    aiSeatIds: [],
    gameState: state,
    waitingFor: state.waiting_for,
    lastCommittedSeq: 0,
    pendingUndoId: null,
    eventHistory: [],
    events: [],
    logHistory: [],
    nextLogSeq: 0,
  });
  return render(
    <>
      <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      <AnimationOverlay containerRef={containerRef} />
      <PlayerHand />
    </>,
  );
}

function attachHandCardRects(card: HTMLElement): void {
  const anchor = card.querySelector<HTMLElement>("[data-draw-hand-card]");
  expect(anchor, "the real hand card has its measured anchor").not.toBeNull();
  if (!anchor) return;
  anchor.getBoundingClientRect = () => new DOMRect(120, 400, 60, 84);
  Object.defineProperty(anchor, "offsetWidth", { configurable: true, value: 60 });
  Object.defineProperty(anchor, "offsetHeight", { configurable: true, value: 84 });
}

/**
 * Apply Bolt's failed resolution through the real remote dispatch: its exit
 * step lasts 400 ms, its hold starts with that step and is kept open until the
 * commit, leaving its own 450 ms clock 50 ms from its end at the commit.
 */
async function startBoltFailure() {
  const { beforeBolt, afterBolt, afterCancel } = states();
  const manualHold = mountPendingCastHold();
  const view = mountWorld(beforeBolt);
  const startedAt = performance.now();
  const seq = nextSnapshotSeq();
  let run!: Promise<void>;
  await act(async () => {
    run = processRemoteUpdate(
      { state: afterBolt, legalResult: buildLegalActionsResult(), seq },
      [exitBolt, boltReport],
      [],
    );
    await flushMicrotasks(10);
  });
  expect(useGameStore.getState().lastCommittedSeq, "Bolt's failed step has not committed yet").toBe(0);
  expect(targetsIllegalHoldFor(BOLT), "Bolt's hold starts with its failed report").toBeDefined();

  await act(async () => {
    await vi.advanceTimersByTimeAsync(400);
    await flushMicrotasks(30);
  });
  expect(useGameStore.getState().lastCommittedSeq, "Bolt's snapshot commits after its 400 ms exit step").toBe(seq);
  expect(isDispatchIdle(), "Bolt's remote update settled").toBe(true);
  await Promise.allSettled([run]);

  expect(greyRow(BOLT), "Bolt's held grey card is on the stack").not.toBeNull();
  expect(greyFilter(BOLT), "Bolt's held card is grey").toBe("grayscale(1) brightness(0.72)");
  expect(greyRow(UNSUMMON), "Unsummon's pending stack placeholder is still live").not.toBeNull();
  expect(targetsIllegalHoldFor(BOLT), "Bolt's hold is still live after the commit").toBeDefined();
  expect(launchesFor(BOLT), "Bolt's flight waits for its hold").toEqual([]);
  expect(document.querySelector('[data-board-card-flight="resolve-spell"]')).toBeNull();
  expect(flightVeilCovers(useAnimationStore.getState(), BOLT), "Bolt's flight took its veil at the commit").toBe(true);
  return { view, startedAt, boltSeq: seq, afterBolt, afterCancel, manualHold };
}

async function finishRuns(runs: Array<Promise<unknown> | undefined>): Promise<void> {
  abandonPendingDispatches();
  await act(async () => {
    await vi.advanceTimersByTimeAsync(2000);
    await flushMicrotasks(20);
  });
  await Promise.allSettled(runs.filter((run): run is Promise<unknown> => run !== undefined));
}

async function advanceFrames(count: number): Promise<void> {
  for (let frame = 0; frame < count; frame++) {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(16);
      await flushMicrotasks(10);
    });
  }
}

interface RecordedRequest {
  id: number;
  kind: "timeout" | "interval" | "animationFrame";
  /** The delay passed to setTimeout/setInterval (omitted for animation frames). */
  delayMs?: number;
  /** Creation stack of the request. */
  stack: string;
}

interface RequestRecorder {
  /** Requests allocated and not yet fired (timeouts) or cancelled (intervals,
   *  animation frames). */
  live(): RecordedRequest[];
  restore(): void;
}

const PRESENTATION_MODULE_PATHS = [
  "client/src/animation/",
  "client/src/components/animation/",
  "client/src/components/stack/",
  "client/src/hooks/useFlightVeil.ts",
  "client/src/hooks/useLiveElementRects.ts",
  "client/src/hooks/usePendingCastSlotRect.ts",
  "client/src/stores/animationStore.ts",
] as const;

/** The one non-presentation source allowed to keep requesting frames: the
 * hand's drop-position arrow bounces forever while the hand is mounted
 * (`client/src/components/hand/PlayerHand.tsx:915-917`, `repeat: Infinity`),
 * driven by framer-motion's frame loop. Its frames are created inside
 * motion-dom's `processBatch`, so the stack names that exact file and function. */
const ALLOWED_NON_PRESENTATION_SOURCE = {
  file: "motion-dom/dist/es/frameloop/batcher.mjs",
  frame: "processBatch",
  reason: "framer-motion frame loop for PlayerHand.tsx:915-917's infinite drop-arrow bounce",
} as const;

function stackLines(stack: string): string[] {
  return stack
    .split("\n")
    .slice(1)
    .map((line) => line.trim())
    .filter(Boolean)
    .slice(0, 5);
}

function describeLiveRequests(live: readonly RecordedRequest[], timerCount: number): string {
  const total = `vi.getTimerCount() = ${timerCount}; recorder live = ${live.length}`;
  if (live.length === 0) return total;
  return [
    total,
    ...live.map((request, index) => {
      const frames = stackLines(request.stack);
      const delay = request.delayMs === undefined ? "" : `, delay ${request.delayMs} ms`;
      return [
        `live request ${index + 1}: ${request.kind}${delay}`,
        ...(frames.length > 0 ? frames : ["(no creation stack)"]),
      ].join("\n");
    }),
  ].join("\n\n");
}

/** Wrap the fake clock's timers and animation frames so every request
 * allocated from before Bolt fails to the final assertion is accounted for
 * with its creation stack (and delay for timers). Animation frames are also
 * wrapped through the hoisted dispatcher so framer-motion's captured
 * requestAnimationFrame is recorded. Restores what it wrapped. */
function installRequestRecorder(): RequestRecorder {
  const saved = {
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
    setInterval: globalThis.setInterval,
    clearInterval: globalThis.clearInterval,
  };
  const live = new Map<number, RecordedRequest>();

  const recordSet = (kind: "timeout" | "interval", setTimer: typeof setTimeout): typeof setTimeout => {
    return ((handler: TimerHandler, timeout?: number, ...args: unknown[]) => {
      const delayMs = typeof timeout === "number" ? timeout : 0;
      const record: RecordedRequest = {
        id: 0,
        kind,
        delayMs,
        stack: new Error(`timer ${kind} ${delayMs}ms`).stack ?? "",
      };
      const wrapped = typeof handler === "function" && kind === "timeout"
        ? (...callbackArgs: unknown[]) => {
            live.delete(record.id);
            (handler as (...rest: unknown[]) => void)(...callbackArgs);
          }
        : handler;
      const id = setTimer.call(globalThis, wrapped as never, timeout, ...args) as unknown as number;
      record.id = id;
      live.set(id, record);
      return id;
    }) as unknown as typeof setTimeout;
  };

  const recordClear = (clearTimer: typeof clearTimeout): typeof clearTimeout => {
    return ((id?: number) => {
      if (id !== undefined) live.delete(id);
      return clearTimer.call(globalThis, id as never);
    }) as unknown as typeof clearTimeout;
  };

  browser.rafHook.current = (callback) => {
    const record: RecordedRequest = {
      id: 0,
      kind: "animationFrame",
      stack: new Error("requestAnimationFrame").stack ?? "",
    };
    const wrapped: FrameRequestCallback = (time) => {
      live.delete(record.id);
      callback(time);
    };
    const id = browser.fakeRequestAnimationFrame.call(globalThis, wrapped);
    record.id = id;
    live.set(id, record);
    return id;
  };
  browser.cafHook.current = (id) => {
    live.delete(id);
    browser.fakeCancelAnimationFrame.call(globalThis, id);
  };

  globalThis.setTimeout = recordSet("timeout", saved.setTimeout);
  globalThis.setInterval = recordSet(
    "interval",
    saved.setInterval as unknown as typeof setTimeout,
  ) as typeof setInterval;
  globalThis.clearTimeout = recordClear(saved.clearTimeout);
  globalThis.clearInterval = recordClear(
    saved.clearInterval as unknown as typeof clearTimeout,
  ) as typeof clearInterval;

  return {
    live: () => [...live.values()],
    restore: () => {
      globalThis.setTimeout = saved.setTimeout;
      globalThis.clearTimeout = saved.clearTimeout;
      globalThis.setInterval = saved.setInterval;
      globalThis.clearInterval = saved.clearInterval;
      browser.rafHook.current = null;
      browser.cafHook.current = null;
    },
  };
}

function expectNothingLeftFor(recorder: RequestRecorder, ...ids: number[]): void {
  const state = useAnimationStore.getState();
  expect(getTargetsIllegalCuesSnapshot(), "no all-targets-illegal cue remains").toEqual([]);
  expect(document.querySelectorAll("[data-board-card-flight]"), "no card flight arc remains").toHaveLength(0);
  expect(document.querySelector("[data-pending-cast-hold]"), "no pending-cast hold remains").toBeNull();
  for (const id of ids) {
    expect(targetsIllegalHoldFor(id), `no targets-illegal hold remains for ${id}`).toBeUndefined();
    expect(state.flightVeilScopes.has(id), `no flight veil scope remains for ${id}`).toBe(false);
    expect(state.flightVeiledObjectIds.has(id), `no flight veil id remains for ${id}`).toBe(false);
    expect(flightVeilCovers(state, id), `no flight veil covers ${id}`).toBe(false);
  }
  const live = recorder.live();
  const timerCount = vi.getTimerCount();
  const liveDescription = describeLiveRequests(live, timerCount);
  expect(
    live
      .filter((request) => PRESENTATION_MODULE_PATHS.some((path) => request.stack.includes(path)))
      .map(({ kind, delayMs }) => (delayMs === undefined ? { kind } : { kind, delayMs })),
    `no presentation module request remains\n\n${liveDescription}`,
  ).toEqual([]);
  expect(
    live
      .filter((request) => !(
        request.stack.includes(ALLOWED_NON_PRESENTATION_SOURCE.file)
        && request.stack.includes(ALLOWED_NON_PRESENTATION_SOURCE.frame)
      ))
      .map(({ kind, delayMs }) => (delayMs === undefined ? { kind } : { kind, delayMs })),
    `no live request remains except ${ALLOWED_NON_PRESENTATION_SOURCE.reason}\n\n${liveDescription}`,
  ).toEqual([]);
  expect(
    live.length,
    `recorder tracks ${live.length} live request(s) but vi.getTimerCount() is ${timerCount}\n\n${liveDescription}`,
  ).toBe(timerCount);
}

describe("a cancelled Unsummon beside Bolt's held grey card", () => {
  it("ends Bolt's hold early when the player's own CancelCast removes Unsummon's announced stack entry", async () => {
    const { view, boltSeq, afterBolt, afterCancel, manualHold } = await startBoltFailure();
    const cancelSeq = nextSnapshotSeq();
    const submitAction = vi.fn().mockResolvedValue({ events: [cancelled] });
    const adapter = buildEngineAdapterMock(afterBolt, {
      submitAction,
      getSnapshot: vi.fn().mockResolvedValue({
        state: afterCancel,
        legalResult: buildLegalActionsResult(),
        seq: cancelSeq,
      }),
    });
    useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [], waitingFor: afterBolt.waiting_for });
    let cancelRun: Promise<void> | undefined;
    try {
      await act(async () => {
        cancelRun = dispatchAction(CANCEL, 0);
        await flushMicrotasks(30);
      });

      // The local action removed the announced spell's placeholder entry before
      // the cancel's own animation or commit: the hold ends and Bolt launches.
      expect(submitAction, "the player's CancelCast reached the engine").toHaveBeenCalledExactlyOnceWith(CANCEL, 0);
      expect(useGameStore.getState().lastCommittedSeq, "the cancel has not committed yet").toBe(boltSeq);
      expect(targetsIllegalHoldFor(BOLT), "the cancel's stack diff ended Bolt's hold early").toBeUndefined();
      expect(getTargetsIllegalCuesSnapshot(), "Bolt's grey cue ended with the hold").toEqual([]);
      expect(greyRow(BOLT), "Bolt's grey card ended with the hold").toBeNull();
      expect(launchesFor(BOLT), "Bolt's flight launches once when its hold ends early").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      expect(document.querySelector('[data-board-card-flight="resolve-spell"]')).not.toBeNull();
      expect(launchesFor(UNSUMMON), "the cancel's return flight waits for its commit").toEqual([]);

      // Commit the cancelled cast: its own return launch is not gated by Bolt's hold.
      for (let step = 0; step < 4 && useGameStore.getState().lastCommittedSeq !== cancelSeq; step++) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(1);
          await flushMicrotasks(30);
        });
      }
      manualHold.remove();
      expect(useGameStore.getState().lastCommittedSeq, "the cancel commits at its zero-duration step").toBe(cancelSeq);
      expect(isDispatchIdle(), "the cancel dispatch settled").toBe(true);
      expect(launchesFor(BOLT), "Bolt's flight did not launch again on the cancel commit").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      expect(launchesFor(UNSUMMON), "the cancelled card's return launches at its commit").toEqual([
        { objectId: UNSUMMON, mode: "stack-transfer" },
      ]);
      expect(flightVeilAt(useAnimationStore.getState(), UNSUMMON, "Hand"))
        .toMatchObject({ kind: "cancelled-cast-return" });
      expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).not.toBeNull();

      const handCard = view.container.querySelector<HTMLElement>(
        `[data-hand-card][data-object-id="${UNSUMMON}"]`,
      );
      expect(handCard, "the returned Unsummon card is in the real hand").not.toBeNull();
      if (handCard) attachHandCardRects(handCard);

      await advanceFrames(90);
      expect(launchesFor(BOLT), "Bolt launched exactly once through the whole sequence").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      expect(launchesFor(UNSUMMON), "Unsummon launched exactly once through the whole sequence").toEqual([
        { objectId: UNSUMMON, mode: "stack-transfer" },
      ]);
      // A frame request is a leak only if it keeps coming: 30 more frames
      // finish any finite tail and leave only a persistent loop.
      await advanceFrames(30);
      expectNothingLeftFor(recorder, BOLT, UNSUMMON);
    } finally {
      await finishRuns([cancelRun]);
      view.unmount();
    }
  });

  it("keeps Bolt's veil, grey card and later flight when the return card is pressed during the hold", async () => {
    const { view, startedAt, afterCancel, manualHold } = await startBoltFailure();
    const cancelSeq = nextSnapshotSeq();
    let cancelRun: Promise<void> | undefined;
    try {
      // Deliver the cancelled cast through the remote dispatch path: it does
      // not run the local stack-diff hold ending, so Bolt's hold stays live.
      await act(async () => {
        cancelRun = processRemoteUpdate(
          { state: afterCancel, legalResult: buildLegalActionsResult(), seq: cancelSeq },
          [cancelled],
          [],
        );
        await flushMicrotasks(10);
      });
      for (let step = 0; step < 4 && useGameStore.getState().lastCommittedSeq !== cancelSeq; step++) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(1);
          await flushMicrotasks(30);
        });
      }
      manualHold.remove();
      expect(useGameStore.getState().lastCommittedSeq, "the cancelled cast committed").toBe(cancelSeq);
      expect(isDispatchIdle(), "the remote cancel settled").toBe(true);

      // The cancelled card's return launched at its commit, while Bolt's hold
      // is still live: Bolt's hold does not hold back another card's flight.
      expect(targetsIllegalHoldFor(BOLT), "Bolt's hold survived the remote cancel").toBeDefined();
      expect(launchesFor(BOLT), "Bolt's flight still waits for its own hold").toEqual([]);
      expect(launchesFor(UNSUMMON), "the cancelled return launched at once").toEqual([
        { objectId: UNSUMMON, mode: "stack-transfer" },
      ]);
      expect(flightVeilAt(useAnimationStore.getState(), UNSUMMON, "Hand"))
        .toMatchObject({ kind: "cancelled-cast-return" });
      expect(flightVeilCovers(useAnimationStore.getState(), BOLT), "Bolt keeps its flight veil").toBe(true);
      expect(greyRow(BOLT), "Bolt keeps its grey card").not.toBeNull();
      expect(greyFilter(BOLT)).toBe("grayscale(1) brightness(0.72)");

      const handCard = view.container.querySelector<HTMLElement>(
        `[data-hand-card][data-object-id="${UNSUMMON}"]`,
      );
      expect(handCard, "the returning Unsummon card is in the real hand").not.toBeNull();
      if (!handCard) return;
      attachHandCardRects(handCard);
      await act(async () => {
        vi.advanceTimersToNextFrame();
        await flushMicrotasks(10);
      });
      expect(document.querySelector('[data-board-card-flight="stack-transfer"]'))
        .toHaveStyle({ visibility: "visible" });
      expect(handCard).toHaveClass("opacity-0!");
      expect(handCard).not.toHaveStyle({ visibility: "hidden" });

      // Press the returning card while Bolt's hold still has time left.
      const contact = { ...PRIMARY, pointerType: "mouse" };
      fireEvent.pointerDown(handCard, contact);

      expect(document.querySelector('[data-board-card-flight="stack-transfer"]'), "the press ended the return flight")
        .not.toBeInTheDocument();
      expect(flightVeilCovers(useAnimationStore.getState(), UNSUMMON, "Hand"), "the press released its own veil")
        .toBe(false);
      expect(useAnimationStore.getState().flightVeilScopes.has(UNSUMMON)).toBe(false);
      expect(handCard).not.toHaveClass("opacity-0!");
      expect(launchesFor(UNSUMMON), "the press did not relaunch the return").toEqual([
        { objectId: UNSUMMON, mode: "stack-transfer" },
      ]);

      // Bolt kept its veil, grey card and unlaunched flight.
      expect(targetsIllegalHoldFor(BOLT), "Bolt's hold is untouched by the press").toBeDefined();
      expect(getTargetsIllegalCuesSnapshot().some((cue) => cue.mode === "slot" && cue.objectId === BOLT))
        .toBe(true);
      expect(greyRow(BOLT), "Bolt's grey card stays after the press").not.toBeNull();
      expect(greyFilter(BOLT)).toBe("grayscale(1) brightness(0.72)");
      expect(flightVeilCovers(useAnimationStore.getState(), BOLT), "Bolt's veil stays after the press").toBe(true);
      expect(launchesFor(BOLT), "Bolt's flight has not launched yet").toEqual([]);
      expect(document.querySelector('[data-board-card-flight="resolve-spell"]')).toBeNull();

      fireEvent.pointerUp(handCard, contact);

      // Bolt's grey card stays until its own 450 ms end.
      const toEnd = startedAt + 449 - performance.now();
      if (toEnd > 0) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(toEnd);
          await flushMicrotasks(10);
        });
      }
      expect(targetsIllegalHoldFor(BOLT), "Bolt's hold is still live at 449 ms").toBeDefined();
      expect(greyRow(BOLT), "Bolt's grey card is still up at 449 ms").not.toBeNull();
      expect(greyFilter(BOLT)).toBe("grayscale(1) brightness(0.72)");
      expect(launchesFor(BOLT), "Bolt's flight is still waiting at 449 ms").toEqual([]);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(1);
        await flushMicrotasks(20);
      });
      expect(targetsIllegalHoldFor(BOLT), "Bolt's hold ends at 450 ms").toBeUndefined();
      expect(getTargetsIllegalCuesSnapshot(), "Bolt's cue clears at 450 ms").toEqual([]);
      expect(greyRow(BOLT), "Bolt's grey card leaves at 450 ms").toBeNull();
      expect(launchesFor(BOLT), "Bolt's flight launches once at its hold end").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      expect(document.querySelector('[data-board-card-flight="resolve-spell"]')).not.toBeNull();

      await advanceFrames(90);
      expect(launchesFor(BOLT), "Bolt launched exactly once").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      expect(launchesFor(UNSUMMON), "Unsummon launched exactly once").toEqual([
        { objectId: UNSUMMON, mode: "stack-transfer" },
      ]);
      expect(useGameStore.getState().lastCommittedSeq, "the cancelled cast is the committed board").toBe(cancelSeq);
      // A frame request is a leak only if it keeps coming: 30 more frames
      // finish any finite tail and leave only a persistent loop.
      await advanceFrames(30);
      expectNothingLeftFor(recorder, BOLT, UNSUMMON);
    } finally {
      await finishRuns([cancelRun]);
      view.unmount();
    }
  });
});
