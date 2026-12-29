import { create, createStore } from "zustand";

import type { EngineSnapshot, GameEvent, GameObject, ObjectId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { skipsDrawMotion } from "./cardFlightTiming.ts";
import { trackPresentationCue } from "./presentationTail.ts";

export const PHASING_SWEEP_MS = 550;

type Direction = "in" | "out";

interface PhaseTarget {
  direction: Direction;
  incarnation: number;
}

export interface PhasingCue extends PhaseTarget {
  seq: number;
  durationMs: number;
  /** Null while the turn banner owns the beat. */
  startedAt: number | null;
}

export const usePhasingCues = create<ReadonlyMap<ObjectId, PhasingCue>>(() => new Map());

export function useFacePhasing(obj: GameObject | undefined, enabled: boolean) {
  const isPhasedOut = obj?.phase_status?.status === "PhasedOut";
  const cue = usePhasingCues((cues) => enabled && obj?.zone === "Battlefield" ? cues.get(obj.id) : undefined);
  const phaseCue = cue && cue.incarnation === (obj?.incarnation ?? 0)
    && isPhasedOut === (cue.direction === "out") ? cue : undefined;
  const showPhasedOpacity = phaseCue?.startedAt === null ? phaseCue.direction === "in" : isPhasedOut;
  return { isPhasedOut, phaseCue, showPhasedOpacity };
}

interface PhaseBatch {
  seq: number;
  generation: number;
  targets: ReadonlyMap<ObjectId, PhaseTarget>;
}

/** The rendered TurnBanner owns this beat, including its exit. */
export const turnBannerPaint = createStore<boolean>(() => false);

function canPlay(): boolean {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  return animationSpeedMultiplier > 0 && pacingMultipliers.effects > 0
    && typeof document !== "undefined" && !document.hidden && !skipsDrawMotion();
}

/** Capture object transitions at acceptance; start their cues only after publication. */
export function preparePhasingCues(snapshot: EngineSnapshot, events: readonly GameEvent[]): (() => void) | undefined {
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
  for (const [id, direction] of reports) {
    const old = before.gameState.objects[id];
    const next = snapshot.state.objects[id];
    if (old?.zone !== "Battlefield" || next?.zone !== "Battlefield" || old.incarnation !== next.incarnation) continue;
    const wasOut = old.phase_status?.status === "PhasedOut";
    const isOut = next.phase_status?.status === "PhasedOut";
    if (wasOut === isOut || isOut !== (direction === "out")) continue;
    targets.set(id, { direction, incarnation: next.incarnation ?? 0 });
  }
  if (!targets.size) return;

  const batch = { seq: snapshot.seq, generation: before.gameSessionGeneration, targets };
  let settled = false;
  return () => {
    if (settled) return;
    settled = true;
    const shown = useGameStore.getState();
    if (shown.lastCommittedSeq !== batch.seq || shown.gameSessionGeneration !== batch.generation
      || shown.rewindCount !== before.rewindCount || !canPlay()) return;
    start(batch, before.rewindCount);
  };
}

function start({ seq, generation, targets }: PhaseBatch, rewind: number): void {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  const durationMs = PHASING_SWEEP_MS * animationSpeedMultiplier * pacingMultipliers.effects;
  const now = performance.now();
  const banner = turnBannerPaint.getState();
  const cues = new Map<ObjectId, PhasingCue>();
  for (const [id, target] of targets) {
    cues.set(id, { ...target, seq, durationMs, startedAt: banner ? null : now });
  }

  let timer: ReturnType<typeof setTimeout> | undefined;
  let unsubscribeBanner: () => void = () => {};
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
    if (state.rewindCount !== rewind || state.gameSessionGeneration !== generation) {
      stop();
      return;
    }
    if (state.gameState === previous.gameState) return;
    remove((id, cue) => {
      const object = state.gameState?.objects[id];
      return object?.zone !== "Battlefield" || (object.incarnation ?? 0) !== cue.incarnation
        || (object.phase_status?.status === "PhasedOut") !== (cue.direction === "out");
    });
  });
  const unsubscribePreferences = usePreferencesStore.subscribe(({ pacingMultipliers }) => {
    if (pacingMultipliers.effects <= 0) stop();
  });
  function stop(): void {
    clearTimeout(timer);
    unsubscribeBanner?.();
    unsubscribeBoard();
    unsubscribePreferences();
    finish();
    remove(() => true);
  }
  const finish = trackPresentationCue(stop);
  if (!banner) timer = setTimeout(stop, durationMs);
  usePhasingCues.setState((current) => {
    const next = new Map(current);
    for (const [id, cue] of cues) next.set(id, cue);
    return next;
  }, true);
  if (!banner) return;

  function beginAfterBanner(): void {
    if (turnBannerPaint.getState()) return;
    const startedAt = performance.now();
    unsubscribeBanner?.();
    timer = setTimeout(stop, durationMs);
    usePhasingCues.setState((current) => {
      let next: Map<ObjectId, PhasingCue> | undefined;
      for (const [id, cue] of cues) {
        if (current.get(id) !== cue) continue;
        (next ??= new Map(current)).set(id, { ...cue, startedAt });
      }
      return next ?? current;
    }, true);
  }
  unsubscribeBanner = turnBannerPaint.subscribe(beginAfterBanner);
  beginAfterBanner();
}
