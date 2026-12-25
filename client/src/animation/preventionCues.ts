import { create } from "zustand";

import type { ObjectId } from "../adapter/types.ts";
import type { Point } from "./presenters/types.ts";

/** How long a shield is on screen, at normal speed. */
export const PREVENTION_SHIELD_MS = 800;
/** The streaks reach the target first. */
export const PREVENTION_STREAK_MS = 180;

/** One shield over one protected creature or player. */
export interface PreventionCue {
  id: number;
  at: Point;
  /** The protected card: its shield stays on it while it swings or returns. */
  on?: ObjectId;
  /** How far below its card's centre the shield sits, so a number on the card it fights stays readable. */
  drop?: number;
  /** A player's shield hangs under the name bar, or above it where the screen ends, so name and life stay readable. */
  underBar: boolean;
  /** Damage prevented, all sources together (CR 615). */
  amount: number;
  /** Where each source was, to show who was stopped. */
  froms: Point[];
  size: number;
  speed: number;
  /** How long the shield waits before it stamps, so shields of one hit land one after another. */
  waitMs: number;
}

interface PreventionCueStore {
  cues: PreventionCue[];
  show: (cue: Omit<PreventionCue, "id">) => void;
  remove: (id: number) => void;
  clear: () => void;
}

let nextId = 0;

export const usePreventionCues = create<PreventionCueStore>((set) => ({
  cues: [],
  show: (cue) => set(({ cues }) => ({ cues: [...cues, { ...cue, id: (nextId += 1) }] })),
  remove: (id) => set(({ cues }) => ({ cues: cues.filter((cue) => cue.id !== id) })),
  clear: () => set(({ cues }) => (cues.length ? { cues: [] } : {})),
}));
