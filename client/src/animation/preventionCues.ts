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
/** How long an amount counts as unread, and its usual turn, at normal speed. */
export const PREVENTION_READ_MS = 250;
/** How many unread amounts get a full turn before the turns get shorter. */
export const PREVENTION_FULL_TURNS = 3;
/** The shortest turn for an unread amount, at normal speed. */
export const PREVENTION_MIN_TURN_MS = 150;
/** How much longer the newest shield stands than the last one beside it, at normal speed. */
const OUTLASTS_MS = 100;

/** One shield over one protected creature or player. */
export interface PreventionCue {
  id: number;
  /** Who was protected: a target shows one shield at a time, or two hits' side by side. */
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
  /** How long it is on screen, when that is not its normal time. */
  lastsMs?: number;
  speed: number;
  /** How long the shield waits for those before it. */
  waitMs: number;
  /** When it stamps, on the `performance.now` clock. */
  stampsAt: number;
}

interface PreventionCueStore {
  cues: PreventionCue[];
  show: (cue: Omit<PreventionCue, "id" | "waitMs" | "stampsAt" | "side" | "lastsMs">) => void;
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
    const readMs = PREVENTION_READ_MS * cue.speed;
    const here = cues.filter(({ target }) => sameTarget(target, cue.target));
    const own = here.filter(({ hit }) => hit === cue.hit);
    const lands = now + streakMs;
    const placed = (stampsAt: number, beside: readonly PreventionCue[], side?: PreventionCue["side"]): PreventionCue => {
      const lifeMs = PREVENTION_SHIELD_MS * cue.speed;
      const ends = beside.map((other) => other.stampsAt + (other.lastsMs ?? lifeMs) + OUTLASTS_MS * cue.speed);
      return { ...cue, id: (nextId += 1), waitMs: stampsAt - streakMs - now, stampsAt, side, lastsMs: Math.max(lifeMs, ...ends.map((end) => end - stampsAt)) };
    };
    if (own.length) {
      const stampsAt = Math.max(lands, ...own.map((other) => other.stampsAt + other.holdMs));
      return { cues: [...cues, placed(stampsAt, here.filter(({ side }) => side === "left"), own[0]!.side)] };
    }
    // Earlier hits' amounts nobody had time to read: they keep their turns, beside this shield or, where two don't fit, before it.
    // One on the left has to make room now, so it is read only if it already was, not by the time a streak arrives.
    const unread = here.filter((other) => other.stampsAt + readMs > (other.side === "left" ? now : lands)).sort((a, b) => a.stampsAt - b.stampsAt);
    if (!unread.length) return { cues: [...cues, placed(lands, [])] };
    const turnMs = unread.length <= PREVENTION_FULL_TURNS
      ? readMs
      : Math.max(PREVENTION_MIN_TURN_MS, PREVENTION_FULL_TURNS * PREVENTION_READ_MS / unread.length) * cue.speed;
    const side = cue.sideBySide ? "left" : undefined;
    let turn = lands;
    const earlier = unread.map((other, index): PreventionCue => {
      if (index === 0 && other.stampsAt <= lands) {
        // It is up already: it stays, and moves aside.
        turn = Math.max(lands, (cue.sideBySide ? lands : other.stampsAt) + turnMs);
        return { ...other, side };
      }
      const stampsAt = turn;
      turn += turnMs;
      return { ...other, id: (nextId += 1), froms: [], waitMs: stampsAt - now, stampsAt, side, lastsMs: turnMs / PREVENTION_SHIELD_FADE };
    });
    return { cues: [
      // One already read makes room on the left at once.
      ...cues.filter((other) => !unread.includes(other) && !(other.side === "left" && here.includes(other))),
      ...earlier,
      cue.sideBySide ? placed(lands, earlier, "right") : placed(turn, []),
    ] };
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
