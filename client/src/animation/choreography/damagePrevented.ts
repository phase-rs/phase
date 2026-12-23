import type { TargetRef } from "../../adapter/types.ts";
import { sameTarget } from "../preventedHits.ts";
import type { Choreography } from "../presenters/types.ts";
import type { StepEffect } from "../types.ts";
import { showPreventionShield } from "./preventionShield.ts";

/** The steps already shown, so a step's targets get one shield each. */
const shown = new WeakMap<readonly StepEffect[], TargetRef[]>();

/**
 * A prevention whose hits the engine did not name (an older host): one shield
 * per protected creature or player, holding the total, with a streak from each
 * source. Named hits play as attacks instead (`withPreventedHits`).
 */
export const presentDamagePrevented: Choreography = ({ event }, context) => {
  if (event.type !== "DamagePrevented" || !(context.pace > 0)) return;
  const { target } = event.data;
  const done = shown.get(context.stepEffects) ?? [];
  if (done.some((other) => sameTarget(other, target))) return;
  shown.set(context.stepEffects, [...done, target]);

  const all = context.stepEffects.flatMap(({ event: other }) =>
    other.type === "DamagePrevented" && sameTarget(other.data.target, target) ? [other.data] : []);
  showPreventionShield(
    context,
    target,
    all.reduce((total, { amount }) => total + amount, 0),
    all.map(({ source_id }) => source_id),
  );
};
