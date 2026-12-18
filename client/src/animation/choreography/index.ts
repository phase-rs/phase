// ─── Choreography registry ───
// One module per event kind, dispatched by event type. The host never switches
// on an event itself; it calls `presentEffect`, which offers the event to the
// card VFX layer first and otherwise runs the event's Classic choreography.

import { audioManager } from "../../audio/AudioManager.ts";
import { cardVfxSpecFor } from "../../components/animation/cardVfx/cardVfxSpecs.ts";
import { anonymousDrawAnchors, drawAnchors, measureAnonymousDrawHand, type CardPose } from "../../components/animation/cardVfx/cardAnchors.ts";
import { anonymousDrawKey, cardDrawFlight, drawOwner, isCardDrawMove, isDrawPresentation, planCardDrawSlots } from "../cardDrawFlights.ts";
import { skipsDrawMotion } from "../cardFlightTiming.ts";
import type { DrawPresentation } from "../presenters/types.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { libraryBack, objectBack } from "../../services/sleeves.ts";
import { resolvePileSeat } from "../../viewmodel/gameStateView.ts";
import { visibleAnimationImageSnapshot } from "../../components/animation/ResolvedAnimationImage.tsx";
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

const drawHandsByStep = new WeakMap<readonly StepEffect[], Map<number, ReadonlyMap<number, CardPose>>>();
const anonymousHandsByStep = new WeakMap<readonly StepEffect[], Map<number, ReadonlyMap<number, CardPose>>>();

function drawPresentation(effect: StepEffect, context: ChoreographyContext): DrawPresentation | undefined {
  const { event } = effect;
  if ((event.type !== "AnonymousDraw" && !isCardDrawMove(event))
      || context.reduceMotion || skipsDrawMotion() || context.pace <= 0
      || usePreferencesStore.getState().animationSpeedMultiplier <= 0) return;
  const { gameState: pre, engineCommitEpoch: projectionEpoch } = useGameStore.getState();
  const post = useAnimationStore.getState().animationNewState;
  if (event.type === "AnonymousDraw") {
    const { player_id: ownerId, handIndex } = event.data;
    const timing = effect.drawFlight;
    if (!timing || timing.pace <= 0) return;
    let hands = anonymousHandsByStep.get(context.stepEffects);
    if (!hands) anonymousHandsByStep.set(context.stepEffects, hands = new Map());
    let poses = hands.get(ownerId);
    if (!poses) hands.set(ownerId, poses = measureAnonymousDrawHand(ownerId));
    const libraryPileSeat = resolvePileSeat(pre, "library", ownerId);
    const anchors = anonymousDrawAnchors(ownerId, libraryPileSeat, poses.get(anonymousDrawKey(ownerId, handIndex)));
    return anchors && {
      anchors, timing, snapshot: null, projectionEpoch, startsFaceUp: false,
      startBack: libraryBack(pre, libraryPileSeat),
      signal: context.presentationLifetime,
    };
  }
  const id = event.data.object_id;
  const ownerId = effect.drawFlight?.ownerId ?? drawOwner(post, pre, id);
  if (ownerId === undefined) return;
  const timing = effect.drawFlight ?? (() => {
    const slot = planCardDrawSlots(stepEventsOf(context.stepEffects), (object) => drawOwner(post, pre, object)).get(event);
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
  };
}

/** Present one step effect: the card VFX layer's spec, or its Classic
 *  choreography. The layer runs the Classic effect itself when it declines, so
 *  each effect is shown exactly once. Answers whether it was: a draw is not when
 *  no hand on screen can take the card. */
export function presentEffect(effect: StepEffect, context: ChoreographyContext): boolean {
  const { event } = effect;
  const landings = stepLandings(context.stepEffects);
  const offeredAtMs = performance.now();
  const draw = drawPresentation(effect, context);
  if (isDrawPresentation(event) && !draw) return false;
  const classic = () => {
    if (context.presentationLifetime?.aborted) return;
    if (draw && (skipsDrawMotion() || usePreferencesStore.getState().animationSpeedMultiplier <= 0)) return;
    if (event.type === "DamageDealt" && !landings.isPending(effect)) return;
    const elapsedMs = performance.now() - offeredAtMs;
    if (draw && (event.type === "AnonymousDraw" || isCardDrawMove(event))) {
      const { ownerId, pace, delayMs } = draw.timing;
      const handIndex = event.type === "AnonymousDraw" ? event.data.handIndex : undefined;
      const objectId = event.type === "AnonymousDraw" ? anonymousDrawKey(ownerId, event.data.handIndex) : event.data.object_id;
      context.classic.spawnHandDraw({
        ...draw.anchors,
        ...(handIndex !== undefined && { handIndex }),
        objectId, ownerId, snapshotSeq: context.snapshotSeq,
        snapshot: draw.snapshot, projectionEpoch: draw.projectionEpoch,
        startsFaceUp: draw.startsFaceUp, startBack: draw.startBack, endBack: draw.endBack,
        signal: draw.signal,
        pace: context.pace * pace,
        delayMs: Math.max(0, delayMs * context.pace - elapsedMs),
      });
      return;
    }
    presentClassicEffect(effect, { ...context, draw, landings, elapsedMs });
  };
  const specFor = ({ event }: StepEffect) => context.cardVfx.available
    ? cardVfxSpecFor(event, {
        pre: useGameStore.getState().gameState,
        post: useAnimationStore.getState().animationNewState,
        pace: context.pace,
        owningStepMs: context.owningStepMs,
        snapshotSeq: context.snapshotSeq,
        stepEvents: stepEventsOf(context.stepEffects),
        draw,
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
