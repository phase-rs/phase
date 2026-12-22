import type { TargetRef } from "../../adapter/types.ts";
import type { Choreography, Point } from "../presenters/types.ts";
import { usePreventionCues } from "../preventionCues.ts";
import type { StepEffect } from "../types.ts";

const MIN_SIZE = 40;
const MAX_SIZE = 92;
/** A player's shield hangs under the plate, so it can be large without covering life or name. */
const PLAYER_SIZE = 76;

const sameTarget = (a: TargetRef, b: TargetRef): boolean =>
  "Player" in a ? "Player" in b && a.Player === b.Player : "Object" in b && a.Object === b.Object;

/** The steps already shown, so a step's targets get one shield each. */
const shown = new WeakMap<readonly StepEffect[], TargetRef[]>();

/**
 * CR 615: prevented damage lands as one shield per protected creature or player,
 * holding the total, with a streak from each source. A Fog over twenty
 * attackers takes as long as one Bolt.
 */
export const presentDamagePrevented: Choreography = ({ event }, context) => {
  if (event.type !== "DamagePrevented" || !(context.pace > 0)) return;
  const { target } = event.data;
  const done = shown.get(context.stepEffects) ?? [];
  if (done.some((other) => sameTarget(other, target))) return;
  shown.set(context.stepEffects, [...done, target]);

  const { classic } = context;
  const at = classic.damageTargetPosition(target, true);
  if (!at) return;
  const hits = context.stepEffects.flatMap(({ event: other }) =>
    other.type === "DamagePrevented" && sameTarget(other.data.target, target) ? [other.data] : []);
  const froms = hits.flatMap(({ source_id }): Point[] => {
    // A spell that dealt the damage has left the stack by now: where it was is in the snapshot.
    const was = classic.snapshotRect(source_id);
    const from = classic.objectPosition(source_id) ?? (was ? classic.center(was) : null);
    return from ? [from] : [];
  });
  const card = "Object" in target ? classic.objectRect(target.Object) : null;
  const size = card ? Math.max(MIN_SIZE, Math.min(MAX_SIZE, Math.min(card.width, card.height * 1.6) / 2)) : PLAYER_SIZE;
  usePreventionCues.getState().show({
    at,
    underBar: "Player" in target,
    amount: hits.reduce((total, hit) => total + hit.amount, 0),
    froms: context.reduceMotion ? [] : froms,
    size,
    speed: context.pace,
  });
};
