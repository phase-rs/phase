/**
 * One release decision for every card surface.
 *
 * The decision is pure and is taken from the POINTER at release, never from the
 * card's own position: the pointer decides where the card was let go.
 *
 * Sources differ only in their band and in what `play` means to their caller
 * (a hand or wing play, the companion's `CompanionToHand`, the commander's
 * `CastSpell`). The client never decides legality here: `eligible` is the
 * engine-authored affordance the surface already gates its action on, and a
 * release only chooses between the surface's own submit action, its reorder,
 * and a return.
 */

export type CardGestureSource = "hand" | "wing" | "companion" | "commander";

export type CardRelease =
  | { readonly kind: "play" }
  | { readonly kind: "reorder" }
  | { readonly kind: "return" }
  /** Ineligible card let go above its play line: shake, then glide home. */
  | { readonly kind: "refuse" };

/** Framer's pan start; anything past it is a drag, not a click. */
export const PAN_START_PX = 3;
/** Hand cards need a deliberate upward commitment so lateral reorder stays safe. */
export const HAND_PLAY_THRESHOLD_PX = -64;
/** Wing cards and companions cast from a shallower flick. */
export const WING_PLAY_THRESHOLD_PX = -20;
export const COMPANION_PLAY_THRESHOLD_PX = -20;
/** The commander arms upward and vertically dominant, re-checked at release. */
export const COMMANDER_ARM_PX = 80;

export interface GestureOffset {
  readonly x: number;
  readonly y: number;
}

export interface CardReleaseInput {
  readonly source: CardGestureSource;
  /** Pointer offset from the grab point in px (Framer's `info.offset`). */
  readonly offset: GestureOffset;
  /** Release landed inside the hand fan (hand only). */
  readonly insideHand: boolean;
  /** The hand's displayed order maps 1:1 onto `player.hand` and no cast is pending. */
  readonly reorderAllowed: boolean;
  /** The surface's engine-authored action is currently offered. */
  readonly eligible: boolean;
  /** An overlay owns the board. */
  readonly disabled: boolean;
}

export function movedPastPanStart(offset: GestureOffset): boolean {
  return Math.hypot(offset.x, offset.y) > PAN_START_PX;
}

/** At least 80 px up and more up than sideways. */
export function isCommanderArmed(offset: GestureOffset): boolean {
  return -offset.y >= COMMANDER_ARM_PX && -offset.y > Math.abs(offset.x);
}

/** Whether this source's release would submit, recomputed on every sample. */
export function isCardArmed(source: CardGestureSource, offset: GestureOffset): boolean {
  switch (source) {
    case "hand":
      return offset.y < HAND_PLAY_THRESHOLD_PX;
    case "wing":
      return offset.y < WING_PLAY_THRESHOLD_PX;
    case "companion":
      return offset.y < COMPANION_PLAY_THRESHOLD_PX;
    case "commander":
      return isCommanderArmed(offset);
  }
}

export function decideCardRelease(input: CardReleaseInput): CardRelease {
  // An overlay owns the board: a gesture that was already active when it
  // appeared must not send anything behind it.
  if (input.disabled) return { kind: "return" };
  // The hand's reorder branch comes first: a release inside the fan never
  // casts, and a sorted or filtered hand sends nothing at all.
  if (input.source === "hand" && input.insideHand) {
    return input.reorderAllowed ? { kind: "reorder" } : { kind: "return" };
  }
  if (!isCardArmed(input.source, input.offset)) return { kind: "return" };
  return input.eligible ? { kind: "play" } : { kind: "refuse" };
}
