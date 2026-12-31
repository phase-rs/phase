import { cardCentre } from "../../components/animation/paintedCard.ts";
import type { Choreography } from "../presenters/types.ts";
import type { StepEffect } from "../types.ts";

/**
 * An exchange bursts once, for the hit that leads it. When that one was prevented in
 * full, the other half brings the burst as it lands: on the card it struck, where that
 * card is drawn at the moment the two meet.
 */
export function burstForPreventedLead(effect: StepEffect, lead: StepEffect | undefined, context: Parameters<Choreography>[1]): void {
  const { event } = effect;
  const { cardVfx, classic, landings, pace, reduceMotion, vfxQuality } = context;
  if (event.type !== "DamageDealt" || !("Object" in event.data.target) || !landings.bringsBurst(effect, lead)) return;
  if (reduceMotion || vfxQuality === "minimal" || !(pace > 0)) return;
  const { source_id, target, amount } = event.data;
  const at = cardCentre(target.Object) ?? classic.damageTargetPosition(target, event.data.is_combat);
  if (!at) return;
  cardVfx.presentBlow(
    { kind: "blow", sourceId: source_id, target, impactPosition: at, amount, pace, startMs: performance.now(), impactDelayMs: 0 },
    () => classic.particles.slamImpact(at.x, at.y, amount),
  )();
}
