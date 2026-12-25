import { create } from "zustand";

import type { ObjectId, TargetRef } from "../adapter/types.ts";
import type { Point } from "./presenters/types.ts";
import { sameTarget } from "./preventedHits.ts";

/** How long a shield is on screen, at normal speed. */
export const PREVENTION_SHIELD_MS = 800;
/** The streaks reach the target first. */
export const PREVENTION_STREAK_MS = 180;
/** A shield starts to fade at this share of its time. */
export const PREVENTION_SHIELD_FADE = 0.8;

/** One shield over one protected creature or player. */
export interface PreventionCue {
  id: number;
  /** Who was protected: a target shows one shield at a time. */
  target: TargetRef;
  /** The hit it belongs to (`StepEffect.shieldHit`). */
  hit?: number;
  /** How long it stands before the next shield of its hit takes its place. */
  holdMs: number;
  at: Point;
  /** The protected card: its shield stays on it while it swings or returns. */
  on?: ObjectId;
  /** How far below its card's centre the shield sits, so a number on the card it fights stays readable. */
  drop?: number;
  /** A player's shield hangs under the name bar, or above it where the screen ends, so name and life stay readable. */
  underBar: boolean;
  /** The prevented amount, as the engine reported it. */
  amount: number;
  /** Where each source was, to show who was stopped. */
  froms: Point[];
  size: number;
  /** Whether two shields of this size fit side by side here. */
  sideBySide?: boolean;
  /** Which half it stands on while it shares the spot with another hit's shield: the earlier hit's is on the left. */
  side?: "left" | "right";
  /** How long it is on screen, when that is less than its normal time. */
  lastsMs?: number;
  speed: number;
  /** How long the shield waits for the one before it of the same hit. */
  waitMs: number;
  /** When it stamps, on the `performance.now` clock. */
  stampsAt: number;
}

interface PreventionCueStore {
  cues: PreventionCue[];
  show: (cue: Omit<PreventionCue, "id" | "waitMs" | "stampsAt" | "side" | "lastsMs">) => void;
  /** The hit `next` lands on `target` in `ms`: earlier hits' shields still waiting there share that time, so each is seen before it. */
  hurry: (target: TargetRef, ms: number, next?: number) => void;
  /** The shield stamps: it takes the place of every one before it on its target, but not of the other hit's beside it. */
  stamp: (id: number) => void;
  remove: (id: number) => void;
  clear: () => void;
}

let nextId = 0;

/** How long the cue's streaks fly before its shield stamps. */
export const streakMsOf = ({ froms, speed }: Pick<PreventionCue, "froms" | "speed">): number =>
  froms.length ? PREVENTION_STREAK_MS * speed : 0;

export const usePreventionCues = create<PreventionCueStore>((set) => ({
  cues: [],
  show: (cue) => set(({ cues }) => {
    const now = performance.now();
    const streakMs = streakMsOf(cue);
    // Never for an earlier hit's shields: the moment of its own hit counts, also when that hit came in an earlier batch.
    const free = cues.filter(({ hit, target }) => hit === cue.hit && sameTarget(target, cue.target)).map(({ stampsAt, holdMs }) => stampsAt + holdMs);
    const stampsAt = Math.max(now + streakMs, ...free);
    const unseen = cues.filter((other) => other.hit !== cue.hit && other.stampsAt > stampsAt && sameTarget(other.target, cue.target));
    if (!unseen.length) return { cues: [...cues, { ...cue, id: (nextId += 1), waitMs: stampsAt - streakMs - now, stampsAt }] };
    // This hit landed at once and left an earlier hit's waiting shields no time. They take turns beside this one and are gone
    // before it; where two don't fit, they and this one share its time.
    const turnMs = cue.holdMs / (unseen.length + (cue.sideBySide ? 0 : 1));
    const late = unseen.map((other, index): PreventionCue => {
      const turn = stampsAt + index * turnMs;
      return { ...other, id: (nextId += 1), froms: [], waitMs: turn - now, stampsAt: turn, holdMs: turnMs, lastsMs: turnMs, side: cue.sideBySide ? "left" : undefined };
    });
    const own = cue.sideBySide ? stampsAt : stampsAt + unseen.length * turnMs;
    return { cues: [
      ...cues.filter((other) => !unseen.includes(other)),
      ...late,
      { ...cue, id: (nextId += 1), waitMs: own - streakMs - now, stampsAt: own, ...(cue.sideBySide ? { side: "right" } : { holdMs: turnMs }) },
    ] };
  }),
  hurry: (target, ms, next) => set(({ cues }) => {
    const now = performance.now();
    const waiting = cues.filter((cue) => cue.stampsAt > now && cue.hit !== next && sameTarget(cue.target, target));
    const turn = (cue: PreventionCue) => Math.min(cue.stampsAt, now + (ms * (waiting.indexOf(cue) + 1)) / (waiting.length + 1));
    if (!(ms > 0) || waiting.every((cue) => turn(cue) === cue.stampsAt)) return {};
    // A new id draws it afresh, with its new times.
    return { cues: cues.map((cue) => waiting.includes(cue)
      ? { ...cue, id: (nextId += 1), froms: [], waitMs: turn(cue) - now, stampsAt: turn(cue) }
      : cue) };
  }),
  stamp: (id) => set(({ cues }) => {
    const stamped = cues.find((cue) => cue.id === id);
    const beside = (cue: PreventionCue) => stamped?.side !== undefined && cue.side !== undefined && cue.side !== stamped.side;
    const left = cues.filter((cue) => !stamped || cue.stampsAt >= stamped.stampsAt || beside(cue) || !sameTarget(cue.target, stamped.target));
    return left.length < cues.length ? { cues: left } : {};
  }),
  remove: (id) => set(({ cues }) => ({ cues: cues.filter((cue) => cue.id !== id) })),
  clear: () => set(({ cues }) => (cues.length ? { cues: [] } : {})),
}));
