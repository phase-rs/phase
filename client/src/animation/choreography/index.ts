// ─── Choreography registry ───
// One module per event kind, dispatched by event type. The host never switches
// on an event itself; it calls `presentEffect`, which offers the event to the
// card VFX layer first and otherwise runs the event's Classic choreography.

import { audioManager } from "../../audio/AudioManager.ts";
import { cardVfxSpecFor } from "../../components/animation/cardVfx/cardVfxSpecs.ts";
import { drawAnchors, type CardPose } from "../../components/animation/cardVfx/cardAnchors.ts";
import { cardDrawFlight, drawOwner, isCardDrawMove, isDrawEffect, planCardDrawSlots } from "../cardDrawFlights.ts";
import { skipsDrawMotion } from "../cardFlightTiming.ts";
import { drawCancelled, presentationCancelEpoch } from "../presentationTail.ts";
import type { DrawPresentation } from "../presenters/types.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { libraryBack, objectBack } from "../../services/sleeves.ts";
import { resolvePileSeat } from "../../viewmodel/gameStateView.ts";
import { getPlayerId } from "../../hooks/usePlayerId.ts";
import { visibleAnimationImageSnapshot } from "../../components/animation/ResolvedAnimationImage.tsx";
import type { AnimationEvent, StepEffect } from "../types.ts";
import type { Choreography, ChoreographyContext } from "../presenters/types.ts";
import { showsDamageNumber } from "../lifePop.ts";
import { stepLandings } from "../stepLandings.ts";
import { quietRemovalFor } from "../quietRemoval.ts";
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
import { presentZoneChanged, quietRemovalPlacement } from "./zoneChanged.ts";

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

const drawHandsByStep = new WeakMap<readonly StepEffect[], Map<number, ReadonlyMap<number, CardPose>>>();

function drawPresentation(effect: StepEffect, context: ChoreographyContext): DrawPresentation | undefined {
  if (!isDrawEffect(effect) || context.reduceMotion || skipsDrawMotion() || context.pace <= 0
      || usePreferencesStore.getState().animationSpeedMultiplier <= 0) return;
  const { event } = effect;
  const { gameState: pre, engineCommitEpoch: projectionEpoch } = useGameStore.getState();
  const post = useAnimationStore.getState().animationNewState;
  const id = event.data.object_id;
  const ownerId = effect.drawFlight?.ownerId ?? drawOwner(post, pre, id);
  if (ownerId === undefined || ownerId !== getPlayerId()) return;
  const timing = effect.drawFlight ?? (() => {
    const slot = planCardDrawSlots(context.stepEffects, (object) => drawOwner(post, pre, object)).get(event);
    return slot && cardDrawFlight(slot, 1);
  })();
  if (!timing || timing.pace <= 0) return;
  let hands = drawHandsByStep.get(context.stepEffects);
  if (!hands) drawHandsByStep.set(context.stepEffects, hands = new Map());
  let poses = hands.get(ownerId);
  if (!poses) hands.set(ownerId, poses = context.classic.measureDrawHand(ownerId));
  const to = poses.get(id);
  if (!to) return;
  const libraryPileSeat = event.data.record?.library_pile_seat ?? resolvePileSeat(pre, "library", ownerId);
  const snapshot = visibleAnimationImageSnapshot(post?.objects[id]);
  return {
    anchors: drawAnchors({
      from: "Library", to: "Hand", ownerId, libraryPileSeat,
    }, id, to),
    timing,
    snapshot,
    projectionEpoch,
    startsFaceUp: snapshot !== null && visibleAnimationImageSnapshot(pre?.objects[id]) !== null,
    startBack: libraryBack(pre, libraryPileSeat),
    endBack: objectBack(post, id),
    signal: context.presentationLifetime,
    cancelEpoch: presentationCancelEpoch(),
  };
}

/** Present one step effect: the card VFX layer's spec, or its Classic
 *  choreography. The layer runs the Classic effect itself when it declines, so
 *  each effect is shown exactly once. Answers whether it was: a draw is not when
 *  no hand on screen can take the card, and a quiet departure is not when
 *  motion is off or no visible surface can anchor it. */
export function presentEffect(effect: StepEffect, context: ChoreographyContext): boolean {
  const { event } = effect;
  const landings = stepLandings(context.stepEffects);
  // Combat blows swing the card from its painted pose (damageDealt.ts); they still report through this step's landings.
  if (event.type === "DamageDealt" && event.data.is_combat) {
    presentDamageDealt(effect, { ...context, landings, elapsedMs: 0 });
    return true;
  }
  const offeredAtMs = performance.now();
  const draw = drawPresentation(effect, context);
  if (isDrawEffect(effect) && !draw) return false;
  const stepEvents = stepEventsOf(context.stepEffects);
  const removal = quietRemovalFor(event, stepEvents, effect.quietRemoval);
  const removalPace = context.pace * (effect.quietRemovalPacing ?? 1);
  if (removal) {
    if (context.reduceMotion || skipsDrawMotion() || removalPace <= 0
      || usePreferencesStore.getState().animationSpeedMultiplier <= 0) return false;
    if (event.type === "ZoneChanged"
      && quietRemovalPlacement(event, removal.look, context.classic) === null) return false;
  }
  const quietRemoval = removal && { ...removal, pace: removalPace };
  const quietEnded = removal ? context.trackQuiet?.(effect) : undefined;
  const quietLanded = removal?.look === "graveyard" ? landings.registerRemoval(effect) : undefined;
  let quietEndReported = false;
  const reportQuietEnded = () => {
    if (quietEndReported) return;
    quietEndReported = true;
    quietEnded?.();
  };
  const onQuietRemovalLanded = quietLanded || quietEnded
    ? () => {
        quietLanded?.();
        reportQuietEnded();
      }
    : undefined;
  const classic = () => {
    if (context.presentationLifetime?.aborted) {
      // The Classic fallback will not run, so the quiet cue has ended here.
      reportQuietEnded();
      return;
    }
    if (draw && (drawCancelled(draw) || skipsDrawMotion() || usePreferencesStore.getState().animationSpeedMultiplier <= 0)) return;
    if (event.type === "DamageDealt" && !landings.isPending(effect)) return;
    const elapsedMs = performance.now() - offeredAtMs;
    if (draw && isCardDrawMove(event)) {
      const { ownerId, pace, delayMs } = draw.timing;
      const objectId = event.data.object_id;
      context.classic.spawnHandDraw({
        ...draw.anchors,
        objectId, ownerId, snapshotSeq: context.snapshotSeq,
        snapshot: draw.snapshot, projectionEpoch: draw.projectionEpoch,
        startsFaceUp: draw.startsFaceUp, startBack: draw.startBack, endBack: draw.endBack,
        signal: draw.signal,
        cancelEpoch: draw.cancelEpoch,
        pace: context.pace * pace,
        delayMs: Math.max(0, delayMs * context.pace - elapsedMs),
      });
      return;
    }
    // An exile departure registers no landing up front: its WebGL dissolve may
    // commit early. When Classic takes it over (maybe 120 ms into the step),
    // its box must hold the step open until it is done.
    const classicLanded = removal && !quietLanded ? landings.registerRemoval(effect) : undefined;
    const onLanded = classicLanded
      ? () => {
          classicLanded();
          onQuietRemovalLanded?.();
        }
      : onQuietRemovalLanded;
    presentClassicEffect(effect, { ...context, draw, landings, quietRemoval, onQuietRemovalLanded: onLanded, elapsedMs });
  };
  const specFor = ({ event }: StepEffect) => context.cardVfx.available
    ? cardVfxSpecFor(event, {
        pre: useGameStore.getState().gameState,
        post: useAnimationStore.getState().animationNewState,
        pace: context.pace,
        owningStepMs: context.owningStepMs,
        snapshotSeq: context.snapshotSeq,
        stepEvents,
        draw,
        quietRemoval: removal ?? null,
        reportedBattlefieldExit: effect.reportedBattlefieldExit,
        quietRemovalPacing: effect.quietRemovalPacing,
        removalSignal: context.presentationLifetime,
        removalBounds: removal ? context.classic.presentingBounds() : undefined,
        onQuietRemovalLanded,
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
    return true;
  }
  const spec = specFor(effect);
  // Every damage presenter reports through the same once-only landing.
  if (!spec) classic();
  else context.cardVfx.present(
    spec.kind === "damage" ? { ...spec, awaited: () => landings.isPending(effect) } : spec,
    classic,
    onImpact,
  );
  return true;
}
