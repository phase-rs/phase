import { sameTarget } from "../preventedHits.ts";
import type { Choreography } from "../presenters/types.ts";
import { showPreventionShield } from "./preventionShield.ts";

/**
 * A prevention no hit in this batch shows: its shield, with the reported amount.
 * Its source sends no streak: it may be what prevented the damage, or have swung
 * already. Hits the engine names play as attacks (`withPreventedHits`).
 */
export const presentDamagePrevented: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "DamagePrevented") return;
  const { target, amount } = event.data;
  const ahead = context.stepEffects.slice(0, context.stepEffects.indexOf(effect)).filter(({ event: other }) =>
    other.type === "DamagePrevented" && sameTarget(other.data.target, target));
  showPreventionShield(context, target, [amount], [], ahead.length);
};
