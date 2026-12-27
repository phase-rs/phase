import { create } from "zustand";

import type { EngineSnapshot, GameEvent, ObjectId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { useUiStore } from "../stores/uiStore.ts";
import { skipsDrawMotion } from "./cardFlightTiming.ts";
import { trackFlight } from "./presentationTail.ts";
import { TURN_BANNER_FADE_MS } from "./types.ts";

export const PHASING_SWEEP_MS = 550;

type Direction = "in" | "out";
interface PhaseTarget {
  direction: Direction;
  incarnation: number;
  holdTilt: boolean;
}

export interface PhasingCue extends PhaseTarget {
  seq: number;
  generation: number;
  rewind: number;
  durationMs: number;
  /** Null while the turn banner owns the beat. */
  startedAt: number | null;
}

export const usePhasingCues = create<ReadonlyMap<ObjectId, PhasingCue>>(() => new Map());

interface PhaseBatch {
  seq: number;
  generation: number;
  targets: ReadonlyMap<ObjectId, PhaseTarget>;
}

let prepared: PhaseBatch | undefined;

let bannerFadeUntil = 0;
let bannerGeneration: number | undefined;
const unsubscribeBannerClock = useUiStore.subscribe((state, previous) => {
  if (previous.showTurnBanner && !state.showTurnBanner) {
    bannerFadeUntil = performance.now() + TURN_BANNER_FADE_MS;
    bannerGeneration = useGameStore.getState().gameSessionGeneration;
  }
});
import.meta.hot?.dispose(unsubscribeBannerClock);

/** The only pre-publication read: keep the old painted angle on the first render. */
export function preparedPhasingTilt(seq: number, generation: number, id: ObjectId): boolean {
  return prepared?.seq === seq && prepared.generation === generation
    && prepared.targets.get(id)?.holdTilt === true;
}

function canPlay(): boolean {
  return usePreferencesStore.getState().animationSpeedMultiplier > 0
    && !(typeof document !== "undefined" && document.hidden) && !skipsDrawMotion();
}

/** Called at the acceptance boundary, before React sees the board. No cue is started here. */
export function preparePhasingCues(snapshot: EngineSnapshot, events: readonly GameEvent[]): ((published: boolean) => void) | undefined {
  const before = useGameStore.getState();
  if (snapshot.seq <= before.lastCommittedSeq || !before.gameState) return;
  let reports: Map<ObjectId, Direction> | undefined;
  for (const event of events) {
    if (event.type === "PermanentPhasedOut" || event.type === "PermanentPhasedIn") {
      reports ??= new Map();
      reports.set(event.data.object_id, event.type === "PermanentPhasedOut" ? "out" : "in");
    } else if (event.type === "ZoneChanged" && event.data.from === "Battlefield" && event.data.to !== "Battlefield") {
      reports?.delete(event.data.object_id);
    }
  }
  if (!reports?.size || !canPlay()) return;

  const targets = new Map<ObjectId, PhaseTarget>();
  let holdsTilt = false;
  for (const [id, direction] of reports) {
    const old = before.gameState.objects[id];
    const next = snapshot.state.objects[id];
    if (old?.zone !== "Battlefield" || next?.zone !== "Battlefield" || old.incarnation !== next.incarnation) continue;
    const wasOut = old.phase_status?.status === "PhasedOut";
    const isOut = next.phase_status?.status === "PhasedOut";
    if (wasOut === isOut || isOut !== (direction === "out")) continue;
    const holdTilt = direction === "in" && old.tapped;
    holdsTilt ||= holdTilt && !next.tapped;
    targets.set(id, { direction, incarnation: next.incarnation ?? 0, holdTilt });
  }
  if (!targets.size) return;

  const batch = { seq: snapshot.seq, generation: before.gameSessionGeneration, targets };
  if (holdsTilt) prepared = batch;
  let settled = false;
  return (published) => {
    if (settled) return;
    settled = true;
    if (prepared === batch) prepared = undefined;
    const shown = useGameStore.getState();
    if (!published || shown.lastCommittedSeq !== batch.seq || shown.gameSessionGeneration !== batch.generation
      || shown.rewindCount !== before.rewindCount || !canPlay()) return;
    start(batch, before.rewindCount);
  };
}

function start({ seq, generation, targets }: PhaseBatch, rewind: number): void {
  const durationMs = PHASING_SWEEP_MS * usePreferencesStore.getState().animationSpeedMultiplier;
  const now = performance.now();
  const banner = useUiStore.getState().showTurnBanner || (bannerGeneration === generation && now < bannerFadeUntil);
  const cues = new Map<ObjectId, PhasingCue>();
  let hasWaiting = false;
  let hasRunning = false;
  for (const [id, target] of targets) {
    const wait = banner && target.direction === "in";
    hasWaiting ||= wait;
    hasRunning ||= !wait;
    cues.set(id, { ...target, seq, generation, rewind, durationMs, startedAt: wait ? null : now });
  }

  let sweepTimer: ReturnType<typeof setTimeout> | undefined;
  let delayedTimer: ReturnType<typeof setTimeout> | undefined;
  let fadeTimer: ReturnType<typeof setTimeout> | undefined;
  let unsubscribe: (() => void) | undefined;
  function remove(matches: (id: ObjectId, cue: PhasingCue) => boolean): void {
    usePhasingCues.setState((current) => {
      let next: Map<ObjectId, PhasingCue> | undefined;
      for (const [id, cue] of cues) {
        if (current.get(id)?.seq !== seq || !matches(id, cue)) continue;
        (next ??= new Map(current)).delete(id);
      }
      return next ?? current;
    }, true);
  }
  const unsubscribeBoard = useGameStore.subscribe((state, previous) => {
    if (state.gameState === previous.gameState && state.rewindCount === rewind
      && state.gameSessionGeneration === generation) return;
    remove((id, cue) => {
      const object = state.gameState?.objects[id];
      return state.rewindCount !== rewind || state.gameSessionGeneration !== generation
        || object?.zone !== "Battlefield" || (object.incarnation ?? 0) !== cue.incarnation
        || (object.phase_status?.status === "PhasedOut") !== (cue.direction === "out");
    });
  });
  const finish = trackFlight(seq, () => {
    clearTimeout(sweepTimer);
    clearTimeout(delayedTimer);
    clearTimeout(fadeTimer);
    unsubscribe?.();
    unsubscribeBoard();
    remove(() => true);
  });
  function complete(): void {
    unsubscribeBoard();
    finish();
  }
  if (hasRunning) {
    sweepTimer = setTimeout(() => {
      remove((_, cue) => cue.startedAt !== null);
      if (!hasWaiting) complete();
    }, durationMs);
  }
  usePhasingCues.setState((current) => {
    const next = new Map(current);
    for (const [id, cue] of cues) next.set(id, cue);
    return next;
  }, true);
  if (hasWaiting) {
    const beginAfterBanner = () => {
      if (useUiStore.getState().showTurnBanner) return;
      const remainingFade = bannerFadeUntil - performance.now();
      if (remainingFade > 0 && bannerGeneration === generation) {
        fadeTimer = setTimeout(beginAfterBanner, remainingFade);
        return;
      }
      unsubscribe?.();
      const startTime = performance.now();
      usePhasingCues.setState((current) => {
        let next: Map<ObjectId, PhasingCue> | undefined;
        for (const [id, cue] of cues) {
          if (cue.startedAt !== null || current.get(id) !== cue) continue;
          (next ??= new Map(current)).set(id, { ...cue, startedAt: startTime });
        }
        return next ?? current;
      }, true);
      delayedTimer = setTimeout(() => {
        remove((_, cue) => cue.startedAt === null);
        complete();
      }, durationMs);
    };
    unsubscribe = useUiStore.subscribe((state, previous) => {
      if (state.showTurnBanner === previous.showTurnBanner) return;
      clearTimeout(fadeTimer);
      beginAfterBanner();
    });
    beginAfterBanner();
  }
}
