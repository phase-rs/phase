// ─── Choreography registry ───
// One module per event kind, dispatched by event type. The host never switches
// on an event itself; it calls `presentEffect`, which offers the event to the
// card VFX layer first and otherwise runs the event's Classic choreography.

import { audioManager } from "../../audio/AudioManager.ts";
import { cardVfxSpecFor } from "../../components/animation/cardVfx/cardVfxSpecs.ts";
import { cardFlightSpecFor, COUNTER_RIPPLE_MS, COUNTER_WASH_MS, rippleLookFor } from "../../components/animation/cardVfx/cardFlightSpecs.ts";
import { drawAnchors, type CardPose } from "../../components/animation/cardVfx/cardAnchors.ts";
import { cardDrawFlight, drawOwner, isCardDrawMove, isDrawEffect, planCardDrawSlots } from "../cardDrawFlights.ts";
import { isBoardFlightEvent, type BoardFlightTiming } from "../boardMotion.ts";
import { resolvingSourceOf } from "../damageCause.ts";
import type { GameState, ObjectId } from "../../adapter/types.ts";
import { skipsDrawMotion } from "../cardFlightTiming.ts";
import { rememberCommanderReturn } from "../commanderReturn.ts";
import { drawCancelled, presentationCancelEpoch } from "../presentationTail.ts";
import type { DrawPresentation } from "../presenters/types.ts";
import { getPlayerId } from "../../hooks/usePlayerId.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { startLibraryRiffle } from "../../stores/libraryRiffleStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { libraryBack, objectBack } from "../../services/sleeves.ts";
import { isLibraryCardRevealedToViewer, resolvePileSeat } from "../../viewmodel/gameStateView.ts";
import { visibleAnimationImageSnapshot } from "../../components/animation/ResolvedAnimationImage.tsx";
import type { AnimationEvent, StepEffect } from "../types.ts";
import type { Choreography, ChoreographyContext } from "../presenters/types.ts";
import { showsDamageNumber } from "../lifePop.ts";
import { stepLandings } from "../stepLandings.ts";
import { quietRemovalFor } from "../quietRemoval.ts";
import { presentActivationCopy } from "./activationCopy.ts";
import { presentCardsRevealed } from "./cardsRevealed.ts";
import { presentDamageDealt } from "./damageDealt.ts";
import { presentDamagePrevented } from "./damagePrevented.ts";
import { presentDestruction } from "./destruction.ts";
import { presentGroupedDamageFlurry } from "./groupedDamageFlurry.ts";
import { showPreventionShield } from "./preventionShield.ts";
import { burstForPreventedLead } from "./replyBurst.ts";
import { presentLifeChanged } from "./lifeChanged.ts";
import { presentMelded } from "./melded.ts";
import { presentPileLoss } from "./pileLoss.ts";
import { presentPowerToughnessChanged } from "./powerToughnessChanged.ts";
import { presentBoardFlight } from "./spellCast.ts";
import { presentTokenCreated } from "./tokenCreated.ts";
import { presentTurnStarted } from "./turnStarted.ts";
import { presentZoneChanged, quietRemovalPlacement } from "./zoneChanged.ts";
import { presentTargetsIllegal } from "./targetsIllegal.ts";

const CHOREOGRAPHIES: Partial<Record<AnimationEvent["type"], Choreography>> = {
  GroupedDamageFlurry: presentGroupedDamageFlurry,
  DamageDealt: presentDamageDealt,
  DamagePrevented: presentDamagePrevented,
  LifeChanged: presentLifeChanged,
  PowerToughnessChanged: presentPowerToughnessChanged,
  CreatureDestroyed: presentDestruction,
  PermanentSacrificed: presentDestruction,
  TurnStarted: presentTurnStarted,
  ZoneChanged: presentZoneChanged,
  Melded: presentMelded,
  TokenCreated: presentTokenCreated,
  CardsRevealed: presentCardsRevealed,
  AbilityActivated: presentActivationCopy,
  PlayerPerformedAction: ({ event }, { reduceMotion, vfxQuality, pace }) => {
    if (event.type !== "PlayerPerformedAction" || event.data.action !== "ShuffledLibrary"
        || reduceMotion || vfxQuality === "minimal" || pace <= 0) return;
    const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
    const effectsPace = animationSpeedMultiplier * pacingMultipliers.effects;
    if (effectsPace <= 0) return;
    const { gameState: committed, pendingUndoId } = useGameStore.getState();
    if (pendingUndoId !== null) return;
    const state = useAnimationStore.getState().animationNewState ?? committed;
    const seat = resolvePileSeat(state, "library", event.data.player_id);
    if ((committed?.players[seat]?.library?.length ?? 0) < 2) return;
    const library = state?.players[seat]?.library;
    if (!library || library.length < 2 || isLibraryCardRevealedToViewer(state, library[0], getPlayerId())) return;
    startLibraryRiffle(seat, 600 * Math.max(1, effectsPace));
  },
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

interface CounterClock {
  snapshotSeq: number;
  step: readonly StepEffect[];
  travel: Map<ObjectId, BoardFlightTiming>;
}
const counterClocks = new WeakMap<AbortSignal, CounterClock>();

/** The ripple, its victim, and its source can span steps of the same batch.
 * The first offer owns their absolute clock, regardless of renderer or commit time. */
function counterTravel(context: ChoreographyContext, pre: GameState | null) {
  const { presentationLifetime, snapshotSeq, stepEffects, pace } = context;
  if (!presentationLifetime || presentationLifetime.aborted || !(pace > 0)) return;
  let clock = counterClocks.get(presentationLifetime);
  if (!clock || clock.snapshotSeq !== snapshotSeq) {
    clock = { snapshotSeq, step: [], travel: new Map() };
    counterClocks.set(presentationLifetime, clock);
  }
  if (clock.step !== stepEffects) {
    clock.step = stepEffects;
    const now = performance.now();
    for (const { event } of stepEffects) {
      if (event.type !== "SpellCountered") continue;
      const { object_id: victim, countered_by: sourceId } = event.data;
      const source = resolvingSourceOf(sourceId, pre);
      const rippleMs = context.cardVfx.available && source ? COUNTER_RIPPLE_MS : 0;
      const startMs = now + rippleMs * pace;
      const durationMs = COUNTER_WASH_MS * pace;
      const leaveAtMs = startMs + durationMs;
      clock.travel.set(victim, { leaveAtMs, wash: {
        startMs, durationMs, look: rippleLookFor(source?.source.color ?? pre?.objects[sourceId]?.color ?? []),
      } });
      if (source?.origin.zone === "Stack") {
        const id = source.origin.objectId;
        const prior = clock.travel.get(id);
        clock.travel.set(id, { ...prior, leaveAtMs: Math.max(leaveAtMs, prior?.leaveAtMs ?? 0) });
      }
    }
    let earliestStartMs = Infinity;
    for (const timing of clock.travel.values()) {
      if (timing.wash) earliestStartMs = Math.min(earliestStartMs, timing.wash.startMs);
    }
    if (Number.isFinite(earliestStartMs)) {
      for (const [id, timing] of clock.travel) {
        clock.travel.set(id, { ...timing, clockStartMs: earliestStartMs });
      }
    }
  }
  return clock.travel;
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
  if (ownerId === undefined) return;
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
  if (event.type === "StackResolved") return presentTargetsIllegal(effect, context);
  const landings = stepLandings(context.stepEffects);
  // Combat blows swing the card from its painted pose (damageDealt.ts); they still report through this step's landings.
  if (event.type === "DamageDealt" && event.data.is_combat) {
    presentDamageDealt(effect, { ...context, landings, elapsedMs: 0 });
    return true;
  }
  const stackExit = event.type === "ZoneChanged" && event.data.from === "Stack";
  const counter = stackExit || event.type === "SpellCountered"
    ? counterTravel(context, useGameStore.getState().gameState) : undefined;
  const post = useAnimationStore.getState().animationNewState;
  const stepEvents = stepEventsOf(context.stepEffects);
  rememberCommanderReturn(event, post, context.snapshotSeq, context.reduceMotion === true);
  if (effect.pileArrival || isBoardFlightEvent(event, post)) {
    const pre = useGameStore.getState().gameState;
    // Reduced motion zeroes the dispatcher's board pacing so nothing travels; the spec still has to
    // exist for an arrival's still highlight, which presentBoardFlight is the one to choose.
    const still = context.reduceMotion || skipsDrawMotion() || context.vfxQuality === "minimal";
    const pace = context.pace * (still ? 1 : effect.boardFlightPacing ?? 1);
    const boardFlight = cardFlightSpecFor(event, {
      pre, post, pace,
      snapshotSeq: context.snapshotSeq,
      owningStepMs: context.owningStepMs,
      stepEvents,
      pileArrivalSlot: effect.pileArrival,
    });
    if (!boardFlight) return false;
    const cue = stackExit ? counter?.get(event.data.object_id) : undefined;
    const leaveAtMs = Math.max(performance.now() + boardFlight.delayMs, cue?.leaveAtMs ?? 0);
    return presentBoardFlight(effect, { ...context, landings, boardFlight, boardTiming: { ...cue, leaveAtMs } });
  }
  const offeredAtMs = performance.now();
  const draw = drawPresentation(effect, context);
  if (isDrawEffect(effect) && !draw) return false;
  const removal = quietRemovalFor(event, stepEvents, effect.quietRemoval);
  const removalPace = context.pace * (effect.quietRemovalPacing ?? 1);
  const pileLoss = presentPileLoss(effect, context, removal !== undefined, removal ? removalPace : context.pace);
  if (pileLoss !== null) return pileLoss;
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
  const specFor = ({ event, prevented }: StepEffect) => context.cardVfx.available
    ? cardVfxSpecFor(event, {
        pre: useGameStore.getState().gameState,
        post,
        pace: context.pace,
        owningStepMs: context.owningStepMs,
        snapshotSeq: context.snapshotSeq,
        stepEvents,
        draw,
        quietRemoval: removal ?? null,
        reportedBattlefieldExit: effect.reportedBattlefieldExit,
        prevented,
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
        showPreventionShield(context, event.data.target, effect);
        if (event.data.amount === 0) return;
        const position = context.classic.damageTargetPosition(event.data.target, event.data.is_combat);
        if (!position) {
          audioManager.playSfx("DamageDealt");
          return;
        }
        if (landings.followsShake(lead)) {
          audioManager.playSfx("DamageDealt");
          context.classic.spawnFloat(position, -event.data.amount, "#ef4444");
          return;
        }
        burstForPreventedLead(effect, lead, { ...context, landings });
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
