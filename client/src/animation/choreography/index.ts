// ─── Choreography registry ───
// One module per event kind, dispatched by event type. The host never switches
// on an event itself; it calls `presentEffect`, which offers the event to the
// card VFX layer first and otherwise runs the event's Classic choreography.

import { audioManager } from "../../audio/AudioManager.ts";
import { cardVfxSpecFor } from "../../components/animation/cardVfx/cardVfxSpecs.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import type { AnimationEvent, StepEffect } from "../types.ts";
import type { Choreography, ChoreographyContext } from "../presenters/types.ts";
import { showsDamageNumber } from "../lifePop.ts";
import { stepLandings } from "../stepLandings.ts";
import { presentCardsRevealed } from "./cardsRevealed.ts";
import { presentDamageDealt } from "./damageDealt.ts";
import { presentDestruction } from "./destruction.ts";
import { presentGroupedDamageFlurry } from "./groupedDamageFlurry.ts";
import { presentLifeChanged } from "./lifeChanged.ts";
import { presentMelded } from "./melded.ts";
import { presentPowerToughnessChanged } from "./powerToughnessChanged.ts";
import { presentSpellCast } from "./spellCast.ts";
import { presentTokenCreated } from "./tokenCreated.ts";
import { presentTurnStarted } from "./turnStarted.ts";
import { presentZoneChanged } from "./zoneChanged.ts";

const CHOREOGRAPHIES: Partial<Record<AnimationEvent["type"], Choreography>> = {
  GroupedDamageFlurry: presentGroupedDamageFlurry,
  DamageDealt: presentDamageDealt,
  LifeChanged: presentLifeChanged,
  PowerToughnessChanged: presentPowerToughnessChanged,
  CreatureDestroyed: presentDestruction,
  PermanentSacrificed: presentDestruction,
  SpellCast: presentSpellCast,
  TurnStarted: presentTurnStarted,
  ZoneChanged: presentZoneChanged,
  Melded: presentMelded,
  TokenCreated: presentTokenCreated,
  CardsRevealed: presentCardsRevealed,
};

function presentClassicEffect(effect: StepEffect, context: Parameters<Choreography>[1]): void {
  CHOREOGRAPHIES[effect.event.type]?.(effect, context);
}

/** One step's events, built once per step: a 2,000-effect mass pump would otherwise copy the list for every effect. */
const stepEventsByStep = new WeakMap<readonly StepEffect[], AnimationEvent[]>();
function stepEventsOf(stepEffects: readonly StepEffect[]): AnimationEvent[] {
  let events = stepEventsByStep.get(stepEffects);
  if (!events) stepEventsByStep.set(stepEffects, events = stepEffects.map((stepEffect) => stepEffect.event));
  return events;
}

/** Present one step effect: the card VFX layer's spec, or its Classic
 *  choreography. The layer runs the Classic effect itself when it declines, so
 *  each effect is shown exactly once. */
export function presentEffect(effect: StepEffect, context: ChoreographyContext): void {
  const { event } = effect;
  const landings = stepLandings(context.stepEffects);
  // Combat blows swing the card from its painted pose (damageDealt.ts); they still report through this step's landings.
  if (event.type === "DamageDealt" && event.data.is_combat) {
    presentDamageDealt(effect, { ...context, landings, elapsedMs: 0 });
    return;
  }
  const offeredAtMs = performance.now();
  const classic = () => {
    if (context.presentationLifetime?.aborted) return;
    if (event.type === "DamageDealt" && !landings.isPending(effect)) return;
    presentClassicEffect(effect, { ...context, landings, elapsedMs: performance.now() - offeredAtMs });
  };
  const specFor = ({ event }: StepEffect) => context.cardVfx.available
    ? cardVfxSpecFor(event, {
        pre: useGameStore.getState().gameState,
        post: useAnimationStore.getState().animationNewState,
        pace: context.pace,
        owningStepMs: context.owningStepMs,
        snapshotSeq: context.snapshotSeq,
        stepEvents: stepEventsOf(context.stepEffects),
      })
    : null;
  // A pair is one exchange, regardless of which presenter takes its lead hit.
  // Never launch a second flight or guess when the first one will land.
  const lead = event.type === "DamageDealt"
    ? landings.pairLead(effect, (hit) => specFor(hit) !== null)
    : undefined;
  const onImpact = event.type === "DamageDealt"
    ? landings.registerHit(effect, () => {
        const position = context.classic.damageTargetPosition(event.data.target, event.data.is_combat);
        if (!position) {
          audioManager.playSfx("DamageDealt");
          return;
        }
        if (lead) {
          // The exchange shakes once, with its lead.
          audioManager.playSfx("DamageDealt");
          context.classic.spawnFloat(position, -event.data.amount, "#ef4444");
          return;
        }
        context.classic.landDamageHit(
          position,
          event.data.amount,
          "Player" in event.data.target,
          showsDamageNumber(context.stepEffects, event.data.target),
          landings.exchangeAmount(effect),
        );
      })
    : undefined;
  if (lead && onImpact) {
    landings.whenHit(lead, onImpact);
    return;
  }
  const spec = specFor(effect);
  // Every damage presenter reports through the same once-only landing.
  if (!spec) classic();
  else context.cardVfx.present(
    spec.kind === "damage" ? { ...spec, awaited: () => landings.isPending(effect) } : spec,
    classic,
    onImpact,
  );
}
