import type { GameEvent, GameState, LegalActionsResult } from "../adapter/types";
import { audioManager } from "../audio/AudioManager";
import { useAnimationStore, type AnimationStore } from "../stores/animationStore";
import { usePreferencesStore } from "../stores/preferencesStore";
import { pressureMultiplier } from "../utils/stackPressure";
import { effectiveStackPressure } from "../utils/stackThroughput";
import { isDrawEffect } from "./cardDrawFlights.ts";
import { drawMotionPreference } from "./cardFlightTiming.ts";
import { compileBeat } from "./compileStepsToBeats";
import type { AnimationStep } from "./types";
import { HIT_LANDING_TIMEOUT_MS, stepLandings } from "./stepLandings";
import { cancelDrawTails, cancelPresentationTails } from "./presentationTail.ts";

/** Synchronous presentation callback for batches with no timed steps. */
export type ImmediatePresenter = (
  steps: readonly AnimationStep[],
  snapshotSeq: number,
  pace: number,
) => void;

/** One action's presentation, as the dispatcher hands it to the Director. */
export interface DirectorInput {
  /** Normalized steps for this action, in play order. */
  steps: readonly AnimationStep[];
  /** The engine snapshot this action animates; stamped on every queued step. */
  snapshotSeq: number;
  /** Post-action state: supplies `stack.length` for pressure and the overlay's `animationNewState`. */
  state: GameState;
  events?: readonly GameEvent[];
  legalActionsByObject?: LegalActionsResult["legalActionsByObject"];
}

/** Per-category longest waits the overlay showed for a step, so the Director
 *  can recompute the beat from whichever cues are still live. */
export interface LiveCues {
  /** Longest non-draw, non-quiet effect. */
  plainMs: number;
  /** Longest quiet departure shown. */
  quietMs: number;
  /** Longest draw that flew. */
  drawMs: number;
}

export interface Director {
  /** Queue one action's presentation and resolve once its last step has played. */
  play(input: DirectorInput): Promise<void>;
  /** End the current beat now, or settle the whole queue at once. Skipped beats play no SFX. */
  skip(scope: "block" | "all"): void;
  /**
   * Apply the one pace presentation runs at: speed preference × stack pressure.
   * The clock keeps the active beat's timer and uses this from the next arm.
   * Already-presented work retains its captured context; new steps use this pace.
   */
  setPace(pace: number): void;
  /**
   * Register a mounted presenter (the overlay). While one is attached, a beat's
   * clock starts when the presenter reports it presented, not when the store
   * promotes it. Returns the detach function.
   */
  attachPresenter(): () => void;
  /**
   * Register the overlay's synchronous sink for report-only batches. Such a
   * batch has no timed presentation of its own, so it is shown before the
   * snapshot commits without queueing a step or waiting on the clock. Returns
   * the detach function.
   */
  attachImmediatePresenter(presenter: ImmediatePresenter): () => void;
  /** Present a report-only batch through the attached overlay now. */
  presentImmediately(input: Pick<DirectorInput, "steps" | "snapshotSeq" | "state">): void;
  /** The presenter has scheduled `step`'s own cues: start the beat's clock now.
   *  `drawWaitMs` is how long the draws it actually showed take (default: the
   *  step's); `nonDrawWaitMs` is the non-draw time it actually showed (default:
   *  every non-draw effect's duration). `cues` separate the shown waits when a
   *  quiet departure shares the step, so either category can end alone. */
  presented(step: AnimationStep, options?: {
    drawsFlew?: boolean;
    drawWaitMs?: number;
    nonDrawWaitMs?: number;
    cues?: LiveCues;
  }): void;
  /** Every quiet departure in `step` has ended. Recompute the armed wait from
   *  the cues still live; never lengthen an already shorter timer. */
  quietCuesEnded(step: AnimationStep): void;
  /** Session boundary: settle every in-flight `play()` and clear the presentation. */
  abandon(): void;
}

/** The one pace presentation runs at, applied once: speed preference × stack pressure. */
export function directorPace(
  speedMultiplier: number,
  stackLength: number,
  now: number = performance.now(),
): number {
  return Math.max(0, speedMultiplier * pressureMultiplier(effectiveStackPressure(stackLength, now)));
}

/**
 * The Director owns the only clock. The animation store holds the queue and
 * the active step; this module subscribes to it once and arms the single
 * `setTimeout` for the active beat's duration at the applied pace. The overlay
 * schedules nothing.
 *
 * Consequence: `play()` resolves only when its own steps (tagged with a
 * `runId`) have left the store, so a dispatch commit can never outrun the
 * presentation under stack pressure. Direct `enqueueSteps` callers (tests, the
 * VFX gallery) still advance, but without SFX: only a `play()` run plays SFX.
 */
/**
 * How long past its own duration a beat may wait for an attached presenter to
 * report it. Only a stalled or failed render gets this far; the watchdog keeps
 * `play()` (and the dispatch mutex behind it) from waiting forever.
 */
export const PRESENT_GRACE_MS = 1000;

let presenters = 0;
let immediatePresenter: ImmediatePresenter | null = null;
let runSeq = 0;
let scheduledGeneration = -1;
let stepTimer: ReturnType<typeof setTimeout> | null = null;
let stopWaitingForLanding: (() => void) | null = null;
let stopWatchingDrawMotion: (() => void) | undefined;
/** Cuts the draws out of the active step, leaving its other effects their time. */
let dropActiveDraw: (() => void) | undefined;
type ActiveTiming = {
  startMs: number; pace: number; durationMs: number; withoutDrawMs: number; presented: boolean; skipDraw: boolean;
  cues?: LiveCues;
  quietLive: boolean;
  drawLive: boolean;
};
let activeTiming: ActiveTiming | undefined;
/** Launch delays of the active step's draws whose sound has no timer yet. */
let drawCues: number[] = [];
/** Started draw sounds still to come, with the number of cards each one covers. */
const drawCueTimers = new Map<ReturnType<typeof setTimeout>, number>();

function cancelDrawCues() {
  drawCues = [];
  for (const timer of drawCueTimers.keys()) clearTimeout(timer);
  drawCueTimers.clear();
}

/** Cards that launch at the same moment share one sound. */
function startDrawCues(pace: number) {
  const launches = new Map<number, number>();
  for (const delayMs of drawCues) launches.set(delayMs * pace, (launches.get(delayMs * pace) ?? 0) + 1);
  drawCues = [];
  for (const [delay, count] of launches) {
    if (delay <= 0) {
      audioManager.playDraws(count);
      continue;
    }
    const timer = setTimeout(() => {
      drawCueTimers.delete(timer);
      audioManager.playDraws(count);
    }, delay);
    drawCueTimers.set(timer, count);
  }
}

/** The flights are cut, so every draw still to be heard sounds now, once. */
function flushDrawCues() {
  const count = drawCues.length + [...drawCueTimers.values()].reduce((sum, cards) => sum + cards, 0);
  cancelDrawCues();
  if (count > 0) audioManager.playDraws(count);
}

/** Cut every in-flight draw tail and drop the active step's draw wait,
 *  leaving its other effects their own time. */
export function cancelDrawPresentation(): void {
  cancelPresentationTails();
  dropActiveDraw?.();
}

/** Cut only the in-flight draws and the active step's draw wait. A departure
 *  or other cue on the board keeps playing: looking at the hand is no reason to
 *  stop it. */
export function cancelDrawFlights(): void {
  cancelDrawTails();
  dropActiveDraw?.();
}

function isDocumentHidden(): boolean {
  return typeof document !== "undefined" && document.hidden;
}

function clearStepTimer(): void {
  if (stepTimer !== null) {
    clearTimeout(stepTimer);
    stepTimer = null;
  }
}

/** The Director's applied pace, or the speed preference before any `play()`. */
function effectivePace(state: AnimationStore): number {
  return state.pace ?? usePreferencesStore.getState().animationSpeedMultiplier;
}

function hasRun(state: AnimationStore, runId: number): boolean {
  return state.activeStep?.runId === runId || state.queue.some((step) => step.runId === runId);
}

/**
 * One store notification. Every step change (promotion, advance, clear) bumps
 * `activeGeneration`, so this is the only signal the clock needs; other store
 * writes are ignored.
 */
function handleStepChange(): void {
  const state = useAnimationStore.getState();
  if (state.activeGeneration === scheduledGeneration) return;
  scheduledGeneration = state.activeGeneration;
  clearStepTimer();
  stopWaitingForLanding?.();
  stopWaitingForLanding = null;
  stopWatchingDrawMotion?.();
  stopWatchingDrawMotion = undefined;
  activeTiming = undefined;
  dropActiveDraw = undefined;
  flushDrawCues();

  const step = state.activeStep;
  if (!step) return;

  const draw = step.effects.some(isDrawEffect);
  const query = draw ? drawMotionPreference() : undefined;
  const withoutDraw = draw
    ? step.effects.reduce((duration, effect) => isDrawEffect(effect) ? duration : Math.max(duration, effect.duration), 0)
    : step.duration;
  const skipDraw = query?.matches ?? false;
  const timing: ActiveTiming = activeTiming = {
    startMs: performance.now(),
    pace: effectivePace(state),
    durationMs: skipDraw ? withoutDraw : step.duration,
    withoutDrawMs: withoutDraw,
    presented: false,
    skipDraw,
    quietLive: false,
    drawLive: !skipDraw,
  };
  const grace = presenters > 0 ? PRESENT_GRACE_MS : 0;
  if (draw) {
    dropActiveDraw = () => {
      if (timing.skipDraw || activeTiming !== timing) return;
      timing.skipDraw = true;
      flushDrawCues();
      if (timing.presented && timing.cues) {
        timing.drawLive = false;
        settleLiveCues(step, timing);
        return;
      }
      timing.durationMs = timing.withoutDrawMs;
      const remaining = timing.withoutDrawMs * timing.pace - (performance.now() - timing.startMs);
      if (timing.presented) armPresentedStep(step, remaining);
      // Effects other than the draw keep the presenter's grace: it has not reported them yet.
      else armStepTimer(timing.withoutDrawMs > 0 ? Math.max(0, remaining) + grace : 0);
    };
  }
  if (query && !skipDraw) {
    const onChange = ({ matches }: MediaQueryListEvent) => {
      if (matches) dropActiveDraw?.();
    };
    query.addEventListener?.("change", onChange);
    stopWatchingDrawMotion = () => query.removeEventListener?.("change", onChange);
  }
  // Armed first, so a cue that throws cannot leave the step stuck.
  armStepTimer(timing.durationMs * timing.pace + (skipDraw && withoutDraw === 0 ? 0 : grace));
  const beat = compileBeat(step);
  // Only a play() run is audible; a direct enqueue is a test or a preview.
  if (step.runId !== undefined && beat.sfx.length > 0) {
    audioManager.playSfxForStep(beat.sfx, (delayMs) => drawCues.push(delayMs));
    if (presenters === 0) startDrawCues(skipDraw ? 0 : timing.pace);
  }
}

function armStepTimer(delayMs: number): void {
  clearStepTimer();
  stepTimer = setTimeout(() => {
    stepTimer = null;
    useAnimationStore.getState().advanceStep();
  }, Math.max(0, delayMs));
}

function attachPresenter(): () => void {
  presenters += 1;
  return () => {
    presenters -= 1;
  };
}

function attachImmediatePresenter(presenter: ImmediatePresenter): () => void {
  immediatePresenter = presenter;
  return () => {
    if (immediatePresenter === presenter) immediatePresenter = null;
  };
}

/** Show report-only steps through the overlay now, without queueing or waiting. */
function presentImmediately({ steps, snapshotSeq, state }: Pick<DirectorInput, "steps" | "snapshotSeq" | "state">): void {
  if (!immediatePresenter || steps.length === 0 || isDocumentHidden()) return;
  const pace = directorPace(
    usePreferencesStore.getState().animationSpeedMultiplier,
    state.stack.length,
  );
  if (pace <= 0) return;
  immediatePresenter(steps, snapshotSeq, pace);
}

/**
 * The presenter's cue timers exist by now, so a cue due exactly at the beat's
 * end fires before the step advances, and a slow render cannot eat into the
 * beat. Draws with no hand on screen to fly to take no time.
 */
function presented(
  step: AnimationStep,
  { drawsFlew = true, drawWaitMs, nonDrawWaitMs, cues }: {
    drawsFlew?: boolean;
    drawWaitMs?: number;
    nonDrawWaitMs?: number;
    cues?: LiveCues;
  } = {},
): void {
  const state = useAnimationStore.getState();
  const timing = activeTiming;
  if (state.activeStep !== step || !timing) return;
  timing.startMs = performance.now();
  timing.pace = effectivePace(state);
  timing.presented = true;
  if (nonDrawWaitMs !== undefined) {
    timing.withoutDrawMs = nonDrawWaitMs;
    if (timing.skipDraw) timing.durationMs = nonDrawWaitMs;
  }
  if (!drawsFlew) {
    timing.skipDraw = true;
    timing.durationMs = timing.withoutDrawMs;
  } else if (!timing.skipDraw) {
    if (drawWaitMs !== undefined) timing.durationMs = Math.max(timing.withoutDrawMs, drawWaitMs);
    else if (nonDrawWaitMs !== undefined) timing.durationMs = nonDrawWaitMs;
  }
  if (cues) {
    timing.cues = cues;
    timing.quietLive = true;
    timing.drawLive = !timing.skipDraw;
  }
  startDrawCues(timing.skipDraw ? 0 : timing.pace);
  armPresentedStep(step, timing.durationMs * timing.pace);
}

function armPresentedStep(step: AnimationStep, delayMs: number): void {
  clearStepTimer();
  stopWaitingForLanding?.();
  stopWaitingForLanding = null;
  const landings = stepLandings(step.effects);
  stepTimer = setTimeout(() => {
    stepTimer = null;
    if (landings.complete) {
      useAnimationStore.getState().advanceStep();
      return;
    }
    // The beat has elapsed, but its real impact frame has not. Finish through
    // the same reports if a renderer never calls back; late reports are inert.
    stepTimer = setTimeout(() => landings.finish(), HIT_LANDING_TIMEOUT_MS);
    stopWaitingForLanding = landings.whenSettled(() => armStepTimer(0));
  }, Math.max(0, delayMs));
}

/** Shorten the armed wait to the longest cue still live in `step`. Only ever
 *  shortens. */
function settleLiveCues(step: AnimationStep, timing: ActiveTiming): void {
  const cues = timing.cues;
  if (!cues) return;
  const needed = Math.max(
    cues.plainMs,
    timing.drawLive ? cues.drawMs : 0,
    timing.quietLive ? cues.quietMs : 0,
  );
  const elapsed = performance.now() - timing.startMs;
  const remaining = needed * timing.pace - elapsed;
  if (remaining >= timing.durationMs * timing.pace - elapsed) return;
  timing.durationMs = needed;
  armPresentedStep(step, Math.max(0, remaining));
}

/** The step's quiet departures have all ended: recompute its wait from the
 *  cues still live. Only ever shortens the armed timer; with no per-cue
 *  timings supplied there is nothing to settle. */
export function quietCuesEnded(step: AnimationStep): void {
  const timing = activeTiming;
  if (useAnimationStore.getState().activeStep !== step || !timing || !timing.presented) return;
  if (!timing.cues) return;
  timing.quietLive = false;
  settleLiveCues(step, timing);
}

/** A hidden tab renders no frames and nobody hears it: settle the presentation at once. */
function handleVisibilityChange(): void {
  if (!isDocumentHidden()) return;
  cancelPresentationTails();
  cancelDrawCues();
  // Keep an idle store's flight veils and landed life totals: those have
  // independent owners. Presentation tails can outlive the last queued step.
  const state = useAnimationStore.getState();
  if (state.activeStep) {
    state.clearQueue({ keepFlightVeils: true });
  } else {
    state.cancelPresentation();
  }
}

const unsubscribeClock = useAnimationStore.subscribe(handleStepChange);
const unsubscribeSpeed = usePreferencesStore.subscribe((next, previous) => {
  if (next.animationSpeedMultiplier > 0 || previous.animationSpeedMultiplier <= 0) return;
  // Work already running keeps its own clock at speed zero (main's rule), except draws: their
  // flights are cut, so a step no longer waits for them.
  cancelDrawPresentation();
});
if (typeof document !== "undefined") {
  document.addEventListener("visibilitychange", handleVisibilityChange);
}
// A hot update re-evaluates this module; without this the old subscription
// would keep running as a second clock and advance every step twice.
import.meta.hot?.dispose(() => {
  unsubscribeClock();
  unsubscribeSpeed();
  stopWatchingDrawMotion?.();
  cancelDrawCues();
  clearStepTimer();
  if (typeof document !== "undefined") {
    document.removeEventListener("visibilitychange", handleVisibilityChange);
  }
});
// Adopt a step that was already active before this module loaded (a dynamic
// import or an HMR re-evaluation).
handleStepChange();

function waitForRun(runId: number): Promise<void> {
  if (!hasRun(useAnimationStore.getState(), runId)) return Promise.resolve();
  return new Promise<void>((resolve) => {
    const unsubscribe = useAnimationStore.subscribe((state) => {
      if (hasRun(state, runId)) return;
      unsubscribe();
      resolve();
    });
  });
}

function setPace(pace: number): void {
  useAnimationStore.getState().setPace(Math.max(0, pace));
}

async function play(input: DirectorInput): Promise<void> {
  const { steps, snapshotSeq, state } = input;
  if (steps.length === 0) return;
  // A hidden tab queues nothing: no steps, no SFX, no timers.
  if (isDocumentHidden()) return;

  const pace = directorPace(
    usePreferencesStore.getState().animationSpeedMultiplier,
    state.stack.length,
  );

  if (pace <= 0) {
    // Instant speed: no queue, every SFX at once (the legacy behavior). Pace is
    // not published: nothing is presented, so there is no run to pace.
    for (const step of steps) audioManager.playSfxForStep(step.effects);
    return;
  }

  // Publish the pace before the first beat is promoted, so its timer arms at it.
  setPace(pace);
  useAnimationStore.getState().setAnimationNewState(state, input.legalActionsByObject, input.events);
  const runId = ++runSeq;
  useAnimationStore.getState().enqueueSteps(steps, snapshotSeq, runId);
  await waitForRun(runId);
}

// Skip and abandon drop the steps while the overlay and the VFX layer may still
// be drawing flights; un-veiling here would show a card beside its own flight.
function skip(scope: "block" | "all"): void {
  cancelPresentationTails();
  cancelDrawCues();
  if (scope === "all") useAnimationStore.getState().clearQueue({ keepFlightVeils: true });
  else {
    useAnimationStore.getState().cancelPresentation();
    useAnimationStore.getState().advanceStep();
  }
}

// An abandoned action never commits, so its flights must not wait for it.
function abandon(): void {
  cancelPresentationTails();
  cancelDrawCues();
  const store = useAnimationStore.getState();
  store.abandonPendingSnapshotCommits();
  store.clearQueue({ keepFlightVeils: true });
}

export const director: Director = {
  play, skip, setPace, attachPresenter, attachImmediatePresenter, presentImmediately,
  presented, quietCuesEnded, abandon,
};
