import type { ObjectId, TargetRef } from "../../adapter/types.ts";
import type { ChoreographyContext, Point } from "../presenters/types.ts";
import { PREVENTION_SHIELD_MS, usePreventionCues } from "../preventionCues.ts";

const MIN_SIZE = 40;
const MAX_SIZE = 92;
/** A player's shield hangs under the plate, so it can be large without covering life or name. */
const PLAYER_SIZE = 76;
/** How far below a card's centre its shield sits, by the card's height: two cards meet with their centres close. */
const CARD_DROP = 0.18;
/** The next shield stamps when the one before starts to fade, at this share of its time. */
const SHIELD_STAGGER = 0.8;

type ShieldContext = Pick<ChoreographyContext, "classic" | "pace" | "reduceMotion">;

/**
 * CR 615: the shields over a creature or player whose damage was prevented, one
 * after another, each with its reported amount struck through. `streaksFrom` names
 * sources nothing else showed on their way: each sends a streak with the first
 * shield. `ahead` is how many shields already queue on this target.
 */
export function showPreventionShield(
  { classic, pace, reduceMotion }: ShieldContext,
  target: TargetRef,
  amounts: readonly number[],
  streaksFrom: readonly ObjectId[] = [],
  ahead = 0,
): void {
  if (!(pace > 0)) return;
  const at = classic.damageTargetPosition(target, true);
  if (!at) return;
  const froms = reduceMotion ? [] : streaksFrom.flatMap((source): Point[] => {
    // A spell that dealt the damage has left the stack by now: where it was is in the snapshot.
    const was = classic.snapshotRect(source);
    const from = classic.objectPosition(source) ?? (was ? classic.center(was) : null);
    return from ? [from] : [];
  });
  const card = "Object" in target ? classic.objectRect(target.Object) : null;
  const size = card ? Math.max(MIN_SIZE, Math.min(MAX_SIZE, Math.min(card.width, card.height * 1.6) / 2)) : PLAYER_SIZE;
  amounts.filter((amount) => amount > 0).forEach((amount, index) => {
    const waitMs = (ahead + index) * PREVENTION_SHIELD_MS * SHIELD_STAGGER * pace;
    usePreventionCues.getState().show({ at, ...("Object" in target && { on: target.Object }), drop: card ? card.height * CARD_DROP : 0, underBar: "Player" in target, amount, froms: index === 0 ? froms : [], size, speed: pace, waitMs });
  });
}
