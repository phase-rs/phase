import type { GameEvent, ObjectId } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { scrollportRect } from "../../utils/visibleRect.ts";
import {
  holdTargetsIllegal,
  showTargetsIllegalNotice,
  type TargetsIllegalHold,
  type TargetsIllegalRect,
} from "../targetsIllegalCues.ts";
import { holdFlightVeil } from "../presenters/flightVeilHold.ts";
import type { ChoreographyContext } from "../presenters/types.ts";
import type { AnimationEvent, AnimationStep, StepEffect } from "../types.ts";

const MIN_VISIBLE_PX = 8;
const CLIPPING_OVERFLOW: Record<string, true> = { auto: true, clip: true, hidden: true, scroll: true };

function visibleAmount(element: HTMLElement, rect: DOMRect): number {
  let left = Math.max(rect.left, 0);
  let top = Math.max(rect.top, 0);
  let right = Math.min(rect.right, window.innerWidth || Number.POSITIVE_INFINITY);
  let bottom = Math.min(rect.bottom, window.innerHeight || Number.POSITIVE_INFINITY);
  for (let node = element.parentElement; node !== null; node = node.parentElement) {
    const style = getComputedStyle(node);
    const clipsX = CLIPPING_OVERFLOW[style.overflowX] === true;
    const clipsY = CLIPPING_OVERFLOW[style.overflowY] === true;
    if (!clipsX && !clipsY) continue;
    const port = scrollportRect(node);
    if (clipsX) {
      left = Math.max(left, port.left);
      right = Math.min(right, port.right);
    }
    if (clipsY) {
      top = Math.max(top, port.top);
      bottom = Math.min(bottom, port.bottom);
    }
  }
  return Math.min(right - left, bottom - top);
}

function visibleStackCard(objectId: ObjectId): { element: HTMLElement; rect: DOMRect } | null {
  const entries = document.querySelectorAll<HTMLElement>(
    `[data-stack-entry="${objectId}"], [data-grouped-ids~="${objectId}"]`,
  );
  for (const element of entries) {
    if (element.hasAttribute("data-stack-departing")) continue;
    const rect = element.getBoundingClientRect();
    if (!(rect.width > 0) || !(rect.height > 0)) continue;
    if (visibleAmount(element, rect) >= MIN_VISIBLE_PX) return { element, rect };
  }
  return null;
}

/** Keeps the hold open until its board commits, then ends it if a later board
 *  puts the same object back on the stack: that is a new cast, not the failure. */
function followBoard(hold: TargetsIllegalHold, snapshotSeq: number): void {
  const release = hold.keepOpen();
  const check = (state: ReturnType<typeof useGameStore.getState>) => {
    if (state.lastCommittedSeq < snapshotSeq) return;
    if (state.gameState?.stack.some((entry) => entry.id === hold.objectId)) hold.cancel();
    else release();
  };
  const unsubscribe = useGameStore.subscribe(check);
  hold.whenEnded(() => unsubscribe());
  check(useGameStore.getState());
}

/** Whether `event` is the engine's all-targets-illegal resolution report. */
function isTargetsIllegalReport(event: AnimationEvent): event is Extract<GameEvent, { type: "StackResolved" }> {
  return event.type === "StackResolved"
    && event.data.outcome === "AllTargetsIllegal";
}

/** Takes steps that hold only all-targets-illegal reports off the clock: one
 *  before a timed step joins that step, and trailing ones are returned apart, to
 *  be shown without a wait. */
export function splitTrailingReports(steps: AnimationStep[]): { timed: AnimationStep[]; reports: AnimationStep[] } {
  const timed: AnimationStep[] = [];
  let reports: AnimationStep[] = [];
  for (const step of steps) {
    if (step.effects.length > 0 && step.effects.every((effect) => isTargetsIllegalReport(effect.event))) {
      reports.push(step);
    } else {
      timed.push(reports.length === 0 ? step
        : { ...step, effects: [...reports.flatMap((report) => report.effects), ...step.effects] });
      reports = [];
    }
  }
  return { timed, reports };
}

/** Presents an all-targets-illegal report as a held stack card or a reduced-motion
 *  notice. Always false: the report never contributes a wait to its step. */
export function presentTargetsIllegal(effect: StepEffect, context: ChoreographyContext): boolean {
  const { event } = effect;
  if (!isTargetsIllegalReport(event)) return false;
  const pace = context.pace * (effect.targetsIllegalPacing ?? 1);
  if (!(pace > 0) || usePreferencesStore.getState().animationSpeedMultiplier <= 0
    || context.presentationLifetime?.aborted) return false;
  const card = visibleStackCard(event.data.object_id);
  if (!card) return false;
  const rect: TargetsIllegalRect = {
    left: card.rect.left,
    top: card.rect.top,
    width: card.rect.width,
    height: card.rect.height,
  };
  if (context.reduceMotion) {
    showTargetsIllegalNotice(event.data.object_id, rect, pace, context.presentationLifetime);
    return false;
  }
  const hold = holdTargetsIllegal(event.data.object_id, pace, context.presentationLifetime);
  if (hold) {
    // Keep the card hidden everywhere but its stack slot for the whole hold.
    // The stack entry renders the held grey copy itself; other zones can show
    // the committed card when there is no flight to veil.
    const releaseVeil = holdFlightVeil(event.data.object_id, "except-Stack");
    hold.whenEnded(() => releaseVeil());
    followBoard(hold, context.snapshotSeq);
  }
  return false;
}
