import { endsDamage, shareShieldTime, withPreventedHits } from "./preventedHits.ts";
import type { GameEvent, GameState, ObjectId, ReportedLife, SubmitResult } from "../adapter/types";
import type { AnimationEvent, AnimationStep, CardAnimationStyle, PacingCategory, PositionSnapshot, StepEffect } from "./types";
import {
  cardDrawFlight, drawOwner, isCardDrawMove, isDrawEffect, planCardDrawSlots, withCountedDrawMoves,
  type UncountedDraw,
} from "./cardDrawFlights.ts";
import { CLASSIC_DRAW_FLIGHT_MS } from "./cardFlightTiming.ts";
import { BOARD_STACK_SLIDE_MS, isBoardFlightEvent, PILE_ARRIVAL_BATCH_MAX, stackSlideCue } from "./boardMotion.ts";
import { pileDeparturePose } from "../components/animation/cardVfx/cardAnchors.ts";
import { pendingCastObjectId } from "../viewmodel/pendingCast.ts";
import { classifyQuietRemovals, pairBattlefieldDepartures, QUIET_REMOVAL_BOX_MS, QUIET_REMOVAL_FLIGHT_MS, repeatDepartures } from "./quietRemoval.ts";
import {
  type CombatStrikeBand,
  combatStrikeBandForEvent,
  combatStrikeStepMs,
} from "./combatStrike";
import {
  DEFAULT_DURATION,
  EVENT_DURATIONS,
  GROUPED_COMBAT_DAMAGE_DURATION_MS,
  GROUPED_COMBAT_DAMAGE_THRESHOLD,
  GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS,
  GROUPED_EVENT_RUN_THRESHOLD,
  GROUPED_TOKEN_CREATION_THRESHOLD,
  defaultPacingMultipliers,
  eventCategory,
  isGainOfSource,
  isLossOfHit,
} from "./types";

// ---------------------------------------------------------------------------
// Step classification sets
// ---------------------------------------------------------------------------

/** Events that produce no visual output and are skipped entirely. */
const NON_VISUAL_EVENTS = new Set([
  // Un-card gags play out-of-band (`flashUnActionEvents` → UnActionOverlay).
  "UnTellPerformed",
  "PhraseSaid",
  "GotchaSaid",
  "ObjectTouched",
  "PriorityPassed",
  "MulliganStarted",
  "GameStarted",
  "ExtraTurnCreated",
  "ManaAdded",
  // CR 106.4 / CR 605.1a: the trigger events behind `ManaAdded` — a mana ability
  // produced mana, a permanent was tapped for mana. Nothing draws or sounds them;
  // left out of this set, each held every mana tap for an empty 200 ms step
  // before the card turned.
  "ManaAbilityProduced",
  "TappedForMana",
  "DamageCleared",
  "CardsDrawn",
  "PermanentTapped",
  "PermanentUntapped",
  "StackPushed",
  "EmblemCreated",
  "StackResolved",
  // CR 701.17a: the paired ZoneChanged already animates the card leaving the
  // library — same reason CombatDamageDealtToPlayer is non-visual beside
  // DamageDealt. Without this a Mill 5 queues five extra empty steps.
  "Milled",
  // CR 715.2: same class as StackResolved — the chapter ability's own effects
  // are what the player sees; this event exists for meta-triggers.
  "SagaChapterAbilityResolved",
  // CR 603.2: bookkeeping for observer triggers, same class as
  // SagaChapterAbilityResolved; the observed ability's stack entry animates.
  "AbilityTriggered",
  "ReplacementApplied",
  "AttackersDeclared",
  "BlockersDeclared",
  "CombatDamageDealtToPlayer",
  "PlayerCounterChanged",
  // Dice/coin are presented out-of-band by DiceRollOverlay (via flashDiceRoll),
  // not as queued animation steps — same pattern as TurnStarted → the turn banner.
  "DieRolled",
  // CR 706.6: ignored rolls ride the same overlay as the survivors they were
  // dropped from — never a queued step of their own.
  "DieRollIgnored",
  "StartingPlayerContest",
  "CoinFlipped",
  // Engine bookkeeping with nothing on the board to show: the repetition's own events animate.
  "ResolutionHalted",
  "ShortcutRepetition",
  // Placement adds a game-log entry after the mode choice.
  "FaceDilemmaPlaced",
  // A phase boundary is drawn by nothing: no choreography, overlay or sound reads
  // it, and the game log is built from the engine's log entries, not from steps.
  // A pass crossing phases would otherwise queue an empty 200 ms step per phase.
  // TurnStarted stays a step: its banner is flashed by dispatch, its beat is kept.
  "PhaseChanged",
  "PhaseChangedFor",
  // The attachment moves on the board once the update commits (AttachLayer).
  "Attached",
  "Unattached",
  // PermanentCard paints this on the committed tile, not as a queued beat.
  "ControllerChanged",
]);

/** Skipped events that nevertheless keep what follows out of the beats before them. */
const BEAT_ENDING_SILENT_EVENTS = new Set(["PhaseChanged", "PhaseChangedFor", "ManaAbilityProduced", "TappedForMana"]);

/** Whether an event produces no visual output. CR 605.3b: a mana ability's
 *  activation is presented like the mana it adds (`ManaAdded` is non-visual),
 *  so tapping a land plays no ability-activation step or sound. The `kind`
 *  field is supplied by the engine. */
function isNonVisualEvent(event: GameEvent): boolean {
  if (event.type === "PowerToughnessChanged") {
    return event.data.kind !== "BoundaryPresentation"
      || !Number.isSafeInteger(event.data.incarnation)
      || (event.data.incarnation ?? -1) < 0;
  }
  return NON_VISUAL_EVENTS.has(event.type)
    || (event.type === "AbilityActivated" && event.data.kind === "Mana")
    || (event.type === "PlayerPerformedAction" && event.data.action === "FaceDilemma");
}

/** Events that always begin a new step, regardless of context. */
const OWN_STEP_TYPES = new Set([
  "SpellCast",
  "TurnStarted",
  "Melded",
]);

/** Events that merge into the preceding step rather than starting a new one. */
const MERGE_TYPES = new Set(["ZoneChanged", "LifeChanged"]);

// ---------------------------------------------------------------------------
// Grouping strategies
// ---------------------------------------------------------------------------

type GroupingStrategy = (effect: StepEffect, lastStep: AnimationStep) => boolean;

/** How pile arrivals in this batch are presented: the ordinary arrival route,
 *  or one owned by the commit. A commit-owned arrival keeps the reply's
 *  delivery fact only to authorize its still receipt. */
export type PileArrivalPolicy =
  | { kind: "ordinary" }
  | { kind: "commit-owned"; delivery?: SubmitResult["delivery"] };

interface NormalizeEventsOptions {
  /** Per-category pacing multipliers. Each event's category is resolved via
   *  `eventCategory()` and the matching multiplier scales its base duration.
   *  Defaults to neutral pacing (1.0) for every category. */
  pacingMultipliers?: Record<PacingCategory, number>;
  /** The post-event state, when card flights present steps. A spell announced
   *  onto the stack (CR 601.2a) whose cast then pauses for a choice is cast in
   *  a later batch, after the card has left where it was cast from; its
   *  announcement gets a step of its own so the flight lifts the card from there. */
  announcementState?: AnnouncementState | null;
  /** The state BEFORE `events`. Combat strike bands are read from it once,
   *  here, and carried on each effect. Omitted by callers that have none
   *  (tests, previews): every combat hit then keeps today's fixed slam. */
  preEventState?: GameState | null;
  skipBoardMotion?: boolean;
  postEventState?: GameState | null;
  positions?: PositionSnapshot;
  skipDrawMotion?: boolean;
  /** How pile arrivals in this batch are presented. Defaults to commit-owned
   *  with no delivery fact (the direct and remote routes). */
  pileArrivalPolicy?: PileArrivalPolicy;
  quietRemovalPresentation?: CardAnimationStyle | "instant";
}

type AnnouncementState = Pick<GameState, "stack" | "has_pending_cast"> & Partial<Pick<GameState, "derived">>;

/** A permanent's move off the battlefield. */
function leavesBattlefield(event: AnimationEvent): event is Extract<AnimationEvent, { type: "ZoneChanged" }> {
  return event.type === "ZoneChanged" && event.data.from === "Battlefield";
}

/** Group a run of events of one type (e.g. multiple creatures dying) with the
 *  moves off the battlefield reported among them: CR 701.8a / CR 701.21a, the
 *  engine reports each destroyed or sacrificed permanent's move to its owner's
 *  graveyard just before the destruction or sacrifice itself. */
function sameTypeGrouping(effect: StepEffect, lastStep: AnimationStep): boolean {
  return lastStep.effects.every(
    ({ event }) => event.type === effect.event.type || leavesBattlefield(event)
      || ((effect.event.type === "CreatureDestroyed" || effect.event.type === "PermanentSacrificed") && libraryShuffle(event)),
  );
}

/** Only consecutive P/T effects share a step; departures are independent. */
function sameEventTypeGrouping(effect: StepEffect, lastStep: AnimationStep): boolean {
  return lastStep.effects.every(({ event }) => event.type === effect.event.type);
}

/** Turning tiles all turn over when the update commits, so ten cards must not
 *  wait ten steps first. */
function turnGrouping(_effect: StepEffect, lastStep: AnimationStep): boolean {
  return lastStep.effects.every(({ event }) => event.type === "Transformed" || event.type === "TurnedFaceUp");
}

/** CR 701.24a: a library redirect may report its shuffle before the destruction completes. */
function libraryShuffle(event: AnimationEvent): boolean {
  return event.type === "PlayerPerformedAction" && event.data.action === "ShuffledLibrary";
}

/** Adjacent reports keep their move and a library redirect's shuffle in one
 * step. A separately presented event keeps its own beat; the pair still
 * determines which presentation owns the departure. */
function canGroupDeparture(events: GameEvent[], index: number, reportIndex: number): boolean {
  const move = events[index];
  const toLibrary = leavesBattlefield(move) && move.data.to === "Library";
  for (let nextIndex = index + 1; nextIndex < reportIndex; nextIndex++) {
    const next = events[nextIndex];
    if (isNonVisualEvent(next) || (toLibrary && libraryShuffle(next))) continue;
    return false;
  }
  return true;
}

/**
 * Finds an existing step that this DamageDealt event is the bidirectional pair of
 * (i.e., source and Object target are swapped), indicating one exchange.
 * The two hits can arrive in either order with other events between.
 */
function findCombatPairMatch(
  effect: StepEffect,
  steps: AnimationStep[],
  combatStepHits: ReadonlySet<GameEvent>,
  noncombatEffectHits: ReadonlySet<GameEvent>,
): { step: AnimationStep; previous: StepEffect } | null {
  if (effect.event.type !== "DamageDealt") return null;
  const { source_id, target, is_combat, amount, damage_batch_id } = effect.event.data;
  if (!("Object" in target)) return null;
  const hitsInExchange = is_combat ? combatStepHits : noncombatEffectHits;

  for (const step of steps) {
    for (const e of step.effects) {
      if (e.event.type !== "DamageDealt") continue;
      const previousBatch = e.event.data.damage_batch_id;
      if (damage_batch_id !== undefined || previousBatch !== undefined) {
        if (damage_batch_id !== previousBatch || is_combat !== e.event.data.is_combat) continue;
      } else if (!hitsInExchange.has(e.event)
        && ((amount === 0 && effect.prevented?.length) || (e.event.data.amount === 0 && e.prevented?.length))) {
        // Older events use the effect or combat-step boundaries for synthesized hits.
        continue;
      }
      const prevTarget = e.event.data.target;
      if (
        e.event.data.source_id === target.Object &&
        "Object" in prevTarget &&
        prevTarget.Object === source_id
      ) {
        return { step, previous: e };
      }
    }
  }
  return null;
}

/**
 * Maps event types to their grouping strategy.
 * To add a new grouping behavior, register it here.
 */
const GROUPING_STRATEGIES: Map<string, GroupingStrategy> = new Map([
  // Group consecutive shield-only prevention reports in one presentation step.
  ["DamagePrevented", sameEventTypeGrouping],
  ["PowerToughnessChanged", sameEventTypeGrouping],
  ["CreatureDestroyed", sameTypeGrouping],
  ["PermanentSacrificed", sameTypeGrouping],
  ["Transformed", turnGrouping],
  ["TurnedFaceUp", turnGrouping],
]);

/**
 * CR 701.42a: a meld exiles both cards of the pair and returns them as one
 * melded permanent. The `Melded` forge animation presents that whole sequence,
 * so the pair's preceding exile and entry moves are not animated separately.
 *
 * CR 400.7j: a replacement can send either exile attempt to another public
 * zone (or keep the card on the battlefield) and the meld still happens, so a
 * component's meld moves are identified by their place in the sequence rather
 * than by destination: walking back from `Melded`, the survivor's latest move
 * onto the battlefield is its entry, and each card's latest move off the
 * battlefield is its exile attempt. Earlier moves of either card stay animated.
 * A `refuted` report has no forge, so its pair's moves stay animated too.
 */
function meldPresentedZoneChanges(events: GameEvent[], refuted: ReadonlySet<number>): Set<number> {
  const presented = new Set<number>();
  events.forEach((event, meldIndex) => {
    if (event.type !== "Melded" || refuted.has(meldIndex)) return;
    const { object_id: survivor, partner_id: partner } = event.data;
    for (const component of [survivor, partner]) {
      let awaitingEntry = component === survivor;
      for (let index = meldIndex - 1; index >= 0; index--) {
        const candidate = events[index];
        if (candidate.type !== "ZoneChanged" || candidate.data.object_id !== component) continue;
        const { from, to } = candidate.data;
        if (awaitingEntry && to === "Battlefield") {
          presented.add(index);
          awaitingEntry = false;
          if (from !== "Battlefield") continue;
        } else if (from === "Battlefield" && to !== "Battlefield") {
          presented.add(index);
        }
        break;
      }
    }
  });
  return presented;
}

/** Whether `state` has `id` on the battlefield as a melded permanent. */
function isMeldedPermanent(state: GameState, id: number): boolean {
  const object = state.objects[id];
  return object?.zone === "Battlefield" && object.merge_kind === "Meld";
}

/**
 * The engine can put the melded permanent on the board, ask a question (an
 * attack destination) and only report `Melded` with the answer. The forge plays
 * with the update that brings the card, so that update is given its `Melded`.
 */
function withUnreportedMelds(
  events: GameEvent[],
  before: GameState | null | undefined,
  after: GameState | null | undefined,
): GameEvent[] {
  if (!before || !after || events.length === 0) return events;
  const melds = after.battlefield.flatMap((id): GameEvent[] => {
    const object = after.objects[id];
    if (!object || !isMeldedPermanent(after, id) || isMeldedPermanent(before, id)) return [];
    const partner = object.merged_components?.find((id) => id !== object.id);
    if (partner === undefined
      || events.some((event) => event.type === "Melded" && event.data.object_id === object.id)) return [];
    return [{ type: "Melded", data: { object_id: object.id, partner_id: partner, controller: object.controller } }];
  });
  // Appended, so every reported event keeps its position.
  return melds.length === 0 ? events : [...events, ...melds];
}

// ---------------------------------------------------------------------------
// Step construction helpers
// ---------------------------------------------------------------------------

function toEffect(
  event: GameEvent,
  sourceEventOrder: number,
  pacingMultipliers: Record<PacingCategory, number>,
  strikeBand?: CombatStrikeBand,
): StepEffect {
  const baseDuration = EVENT_DURATIONS[event.type] ?? DEFAULT_DURATION;
  const multiplier = pacingMultipliers[eventCategory(event.type)];
  const pacedMs = Math.round(baseDuration * multiplier);
  const effect: StepEffect = {
    event,
    duration: strikeBand ? combatStrikeStepMs(strikeBand, pacedMs) : pacedMs,
  };
  if (strikeBand) effect.strikeBand = strikeBand;
  if (event.type === "LifeChanged") effect.sourceEventOrder = sourceEventOrder;
  return effect;
}

function groupedCombatDamageDuration(
  pacingMultipliers: Record<PacingCategory, number>,
): number {
  return Math.max(
    GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS,
    Math.round(GROUPED_COMBAT_DAMAGE_DURATION_MS * pacingMultipliers.combat),
  );
}

function stepDuration(effects: StepEffect[]): number {
  return Math.max(...effects.map((e) => e.duration));
}

function isCombatPlayerDamage(
  event: GameEvent,
  playerId?: number,
): event is Extract<GameEvent, { type: "DamageDealt" }> {
  if (event.type !== "DamageDealt") return false;
  if (!event.data.is_combat || !("Player" in event.data.target)) return false;
  return playerId === undefined || event.data.target.Player === playerId;
}

function playerDamageTarget(
  event: Extract<GameEvent, { type: "DamageDealt" }>,
): number {
  if (!("Player" in event.data.target)) {
    throw new Error("Expected player-targeted damage event");
  }
  return event.data.target.Player;
}

interface GroupedReplacement {
  aggregateIndex: number;
  /** The sources whose hits this flurry presents (the aggregate's source amounts). */
  sourceIds: ReadonlySet<number>;
  maxMatchedDamageIndex: number;
  skipIndices: Set<number>;
  steps: AnimationStep[];
}

interface AggregateReplacements {
  replacements: GroupedReplacement[];
  fallbackBlockedIndices: Set<number>;
}

type CombatPlayerDamageEvent = Extract<GameEvent, { type: "DamageDealt" }>;

interface DamageIndexEntry {
  index: number;
  event: CombatPlayerDamageEvent;
}

function sourceAmountMap(sourceAmounts: [number, number][]): Map<number, number> {
  const amounts = new Map<number, number>();
  for (const [sourceId, amount] of sourceAmounts) {
    amounts.set(sourceId, (amounts.get(sourceId) ?? 0) + amount);
  }
  return amounts;
}

function isCombatDamageSideEffect(event: GameEvent | undefined): boolean {
  return event?.type === "PlayerCounterChanged";
}

function damageIndexKey(playerId: number, sourceId: number, amount: number): string {
  return `${playerId}:${sourceId}:${amount}`;
}

function buildCombatDamageIndex(
  events: GameEvent[],
  segmentStart: number,
  segmentEnd: number,
): Map<string, DamageIndexEntry[]> {
  const index = new Map<string, DamageIndexEntry[]>();
  for (let eventIndex = segmentStart; eventIndex <= segmentEnd; eventIndex++) {
    const event = events[eventIndex];
    if (!isCombatPlayerDamage(event)) continue;
    const playerId = playerDamageTarget(event);
    const key = damageIndexKey(playerId, event.data.source_id, event.data.amount);
    const entries = index.get(key) ?? [];
    entries.push({ index: eventIndex, event });
    index.set(key, entries);
  }
  return index;
}

/** The unconsumed life loss that the hit at `damageIndex` causes (CR 120.3a),
 *  which the engine reports before it, and the side effects passed on the way. */
function findLossOfHit(
  events: GameEvent[],
  damageIndex: number,
  segmentStart: number,
  consumed: Set<number>,
): { lifeIndex: number; sideEffectIndices: number[] } | null {
  const hit = events[damageIndex];
  if (!isCombatPlayerDamage(hit)) return null;
  const sideEffectIndices: number[] = [];
  for (let index = damageIndex - 1; index >= segmentStart; index--) {
    const event = events[index];
    // An earlier hit of the same source on the same seat owns any loss further back.
    if (isCombatPlayerDamage(event, playerDamageTarget(hit)) && event.data.source_id === hit.data.source_id) break;
    if (consumed.has(index)) continue;
    if (isCombatDamageSideEffect(event)) {
      sideEffectIndices.push(index);
      continue;
    }
    if (isLossOfHit(event, hit)) return { lifeIndex: index, sideEffectIndices };
  }
  return null;
}

function adjacentCombatSideEffects(
  events: GameEvent[],
  damageIndex: number,
  segmentStart: number,
  segmentEnd: number,
  consumed: Set<number>,
): number[] {
  const sideEffects: number[] = [];
  for (let index = damageIndex - 1; index >= segmentStart; index--) {
    if (consumed.has(index)) continue;
    if (!isCombatDamageSideEffect(events[index])) break;
    sideEffects.push(index);
  }
  for (let index = damageIndex + 1; index <= segmentEnd; index++) {
    if (consumed.has(index)) continue;
    if (!isCombatDamageSideEffect(events[index])) break;
    sideEffects.push(index);
  }
  return sideEffects;
}

/** Mix the origins before the renderer takes a bounded prefix. */
function flurrySourceOrder(landed: number[], stopped: number[]): number[] {
  if (landed.length === 0) return stopped;
  if (stopped.length === 0) return landed;

  const sources: number[] = [];
  const count = Math.max(landed.length, stopped.length);
  for (let i = 0; i < count; i++) {
    if (i < landed.length) sources.push(landed[i]);
    if (i < stopped.length) sources.push(stopped[i]);
  }
  return sources;
}

/**
 * One collapsed run of combat damage to a player. It is presented as a flurry,
 * not card slams, so it carries no strike band and keeps the flurry's own fixed
 * impact delay (`GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS`).
 */
function buildGroupedStep(
  playerId: number,
  sourceIds: number[],
  totalDamage: number,
  hitCount: number,
  lifeChanges: LifeChangeBuckets,
  duration: number,
): AnimationStep {
  const effects: StepEffect[] = [
    {
      event: {
        type: "GroupedDamageFlurry",
        data: { player_id: playerId, source_ids: sourceIds, total_damage: totalDamage, hit_count: hitCount },
      },
      duration,
    },
    ...lifeChangeEffects(lifeChanges),
  ];

  return { effects, duration: stepDuration(effects) };
}

/** One collapsed run's net life change of one kind for a player, plus the total
 *  carried by its final consumed `LifeChanged` event. A collapsed run replaces N
 *  events with one synthesized event, so it uses that final event's report —
 *  never a sum of amounts, which replacement effects can make diverge from the
 *  real sequence, or an earlier total when the final event came from a pre-field
 *  peer. */
interface AggregatedLifeChange {
  playerId: number;
  amount: number;
  /** `undefined` when the chronologically latest event came from a pre-field peer. */
  newTotal: ReportedLife | undefined;
  sourceEventOrder: number;
  /** The latest consumed hit's source, for losses that are hits' results, so the
   *  synthesized event stays the flurry's own loss. */
  damageSource: number | undefined;
}

/** Keyed by seat and kind (a named gain's kind carries its source), so a hit's
 *  loss, a gain and any other loss never net against each other. */
type LifeChangeBuckets = Map<string, AggregatedLifeChange>;

function addLifeChange(
  changes: LifeChangeBuckets,
  event: AnimationEvent,
  sourceEventOrder: number,
): void {
  if (event.type !== "LifeChanged") return;
  const { player_id, amount, new_total, damage_source } = event.data;
  // A named gain is its source's own bucket, so two lifelink sources of one seat
  // stay two gains (CR 702.15e); a named change that is no gain is its hit's loss.
  const kind = damage_source !== undefined
    ? (amount > 0 ? `gain:${damage_source}` : "hit")
    : amount > 0 ? "gain" : "otherLoss";
  const key = `${player_id}:${kind}`;
  const previous = changes.get(key);
  const latest = !previous || previous.sourceEventOrder <= sourceEventOrder;
  changes.set(key, {
    playerId: player_id,
    amount: (previous?.amount ?? 0) + amount,
    newTotal: latest ? new_total : previous.newTotal,
    sourceEventOrder: Math.max(previous?.sourceEventOrder ?? -1, sourceEventOrder),
    damageSource: latest ? damage_source : previous.damageSource,
  });
}

function lifeChangeEffects(changes: LifeChangeBuckets): StepEffect[] {
  const effects: StepEffect[] = [];
  for (const change of changes.values()) {
    if (change.amount === 0) continue;
    effects.push({
      event: {
        type: "LifeChanged",
        data: {
          player_id: change.playerId,
          amount: change.amount,
          new_total: change.newTotal,
          damage_source: change.damageSource,
        },
      },
      duration: EVENT_DURATIONS.LifeChanged,
      displayOnly: true,
      sourceEventOrder: change.sourceEventOrder,
    });
  }
  return effects;
}

function buildLifeChangeStep(lifeChanges: LifeChangeBuckets): AnimationStep {
  const effects = lifeChangeEffects(lifeChanges);
  return { effects, duration: stepDuration(effects) };
}

function contiguousAggregateRunStart(aggregateIndices: number[], aggregatePosition: number): number {
  let runStart = aggregatePosition;
  while (
    runStart > 0 &&
    aggregateIndices[runStart - 1] + 1 === aggregateIndices[runStart]
  ) {
    runStart--;
  }
  return runStart;
}

/** Whether a collapsed run takes a life change into its step: called with the
 *  change's `damage_source`, which is `undefined` for a change the engine names
 *  no source for. */
type LifeChangeClaim = (damageSource: number | undefined) => boolean;

/** The life changes in the window that are no hit's result: gains, and losses the
 *  engine names no damage source for (a gain turned into a loss). They stay with
 *  the collapsed run rather than playing ahead of it. A named loss is its hit's
 *  and pairs through `findLossOfHit`; a named gain (CR 120.3f) is the run's only
 *  if `claims` says its source is one the run presents, because the engine
 *  reports a gain after the hits of its source on the paths measured. */
function findUnlinkedLifeChanges(
  events: GameEvent[],
  segmentStart: number,
  segmentEnd: number,
  consumed: Set<number>,
  claims: LifeChangeClaim,
): { indices: Set<number>; changes: LifeChangeBuckets } {
  const indices = new Set<number>();
  const changes: LifeChangeBuckets = new Map();
  for (let index = segmentStart; index <= segmentEnd; index++) {
    const event = events[index];
    if (consumed.has(index) || event.type !== "LifeChanged") continue;
    const { amount, damage_source } = event.data;
    if (amount === 0) continue;
    if (damage_source !== undefined && amount < 0) continue;
    if (!claims(damage_source)) continue;
    indices.add(index);
    addLifeChange(changes, event, index);
  }
  return { indices, changes };
}

function findAggregateReplacements(
  events: GameEvent[],
  pacingMultipliers: Record<PacingCategory, number>,
): AggregateReplacements {
  const aggregateIndices = events.reduce<number[]>((indices, event, index) => {
    if (event.type === "CombatDamageDealtToPlayer") indices.push(index);
    return indices;
  }, []);
  const replacements: GroupedReplacement[] = [];
  const fallbackBlockedIndices = new Set<number>();
  const duration = groupedCombatDamageDuration(pacingMultipliers);

  for (let aggregatePosition = 0; aggregatePosition < aggregateIndices.length; aggregatePosition++) {
    const aggregateIndex = aggregateIndices[aggregatePosition];
    const event = events[aggregateIndex];
    if (event.type !== "CombatDamageDealtToPlayer") continue;

    const sourceAmounts = (event.data.source_amounts ?? []).filter(([, amount]) => amount > 0);
    const expectedAmounts = sourceAmountMap(sourceAmounts);
    const matchedDamageIndices = new Set<number>();
    const matchedLifeIndices = new Set<number>();
    const consumedLifeChanges: LifeChangeBuckets = new Map();
    const runStartPosition = contiguousAggregateRunStart(aggregateIndices, aggregatePosition);
    const previousAggregateIndex = aggregateIndices[runStartPosition - 1] ?? -1;
    const segmentStart = previousAggregateIndex + 1;
    const segmentEnd = aggregateIndex - 1;
    const playerId = event.data.player_id;
    // Hits of 0 were prevented (`withPreventedHits`): their attackers belong to the same swarm.
    const stopped: DamageIndexEntry[] = [];
    for (let index = segmentEnd; index >= segmentStart && !endsDamage(events[index], true); index--) {
      const hit = events[index];
      if (isCombatPlayerDamage(hit, playerId) && hit.data.amount === 0) stopped.unshift({ index, event: hit });
    }
    if (sourceAmounts.length === 0 || sourceAmounts.length + stopped.length < GROUPED_COMBAT_DAMAGE_THRESHOLD) continue;

    const damageIndex = buildCombatDamageIndex(events, segmentStart, segmentEnd);

    for (const [sourceId, amount] of expectedAmounts) {
      const entries = damageIndex.get(damageIndexKey(playerId, sourceId, amount));
      const matched = entries?.shift();
      if (!matched) {
        matchedDamageIndices.clear();
        break;
      }

      const matchedIndex = matched.index;
      matchedDamageIndices.add(matchedIndex);
      const sideEffectIndices = adjacentCombatSideEffects(
        events,
        matchedIndex,
        segmentStart,
        segmentEnd,
        matchedLifeIndices,
      );
      const lifeChange = findLossOfHit(events, matchedIndex, segmentStart, matchedLifeIndices);
      for (const sideEffectIndex of sideEffectIndices) matchedLifeIndices.add(sideEffectIndex);
      if (lifeChange !== null) {
        matchedLifeIndices.add(lifeChange.lifeIndex);
        for (const sideEffectIndex of lifeChange.sideEffectIndices) matchedLifeIndices.add(sideEffectIndex);
        addLifeChange(consumedLifeChanges, events[lifeChange.lifeIndex], lifeChange.lifeIndex);
      }
    }

    if (matchedDamageIndices.size !== expectedAmounts.size) {
      for (let index = segmentStart; index < aggregateIndex; index++) {
        fallbackBlockedIndices.add(index);
      }
      continue;
    }

    const skipIndices = new Set<number>([
      aggregateIndex, ...matchedDamageIndices, ...matchedLifeIndices, ...stopped.map(({ index }) => index),
    ]);
    const sourceIds = flurrySourceOrder([...expectedAmounts.keys()], stopped.map(({ event: hit }) => hit.data.source_id));
    replacements.push({
      aggregateIndex,
      sourceIds: new Set(sourceIds),
      maxMatchedDamageIndex: Math.max(...matchedDamageIndices),
      skipIndices,
      steps: [
        buildGroupedStep(
          playerId,
          sourceIds,
          event.data.total_damage,
          sourceAmounts.length + stopped.length,
          consumedLifeChanges,
          duration,
        ),
      ],
    });
  }

  const replacementsByAggregate = new Map(replacements.map((replacement) => [replacement.aggregateIndex, replacement]));
  for (let aggregatePosition = 0; aggregatePosition < aggregateIndices.length;) {
    const runStartPosition = aggregatePosition;
    let runEndPosition = aggregatePosition;
    while (
      runEndPosition + 1 < aggregateIndices.length &&
      aggregateIndices[runEndPosition] + 1 === aggregateIndices[runEndPosition + 1]
    ) {
      runEndPosition++;
    }

    const runReplacements = aggregateIndices
      .slice(runStartPosition, runEndPosition + 1)
      .map((index) => replacementsByAggregate.get(index))
      .filter((replacement): replacement is GroupedReplacement => replacement !== undefined);

    if (runReplacements.length > 0) {
      const previousAggregateIndex = aggregateIndices[runStartPosition - 1] ?? -1;
      const segmentStart = previousAggregateIndex + 1;
      const segmentEnd = aggregateIndices[runStartPosition] - 1;
      const lifeWindowStart = Math.max(
        segmentStart,
        Math.max(...runReplacements.map((replacement) => replacement.maxMatchedDamageIndex)) + 1,
      );
      const consumed = new Set<number>();
      for (const replacement of runReplacements) {
        for (const index of replacement.skipIndices) consumed.add(index);
      }
      // An unnamed change goes with the run's last flurry. A named gain goes with
      // the LAST flurry that presents its source (one gain per source, after all
      // of its hits); a source no flurry presents is left to the main loop.
      const lastPosition = runReplacements.length - 1;
      const claimantOf = (source: number) =>
        runReplacements.map((replacement) => replacement.sourceIds.has(source)).lastIndexOf(true);
      const joinFlurryStep = (replacement: GroupedReplacement, changes: LifeChangeBuckets) => {
        const groupedStep = replacement.steps[0];
        groupedStep.effects.push(...lifeChangeEffects(changes));
        groupedStep.duration = stepDuration(groupedStep.effects);
      };
      runReplacements.forEach((targetReplacement, position) => {
        if (runReplacements.length === 1) {
          const unlinkedLife = findUnlinkedLifeChanges(
            events,
            lifeWindowStart,
            segmentEnd,
            consumed,
            (source) => source === undefined || claimantOf(source) === position,
          );
          if (unlinkedLife.indices.size === 0) return;
          for (const index of unlinkedLife.indices) targetReplacement.skipIndices.add(index);
          joinFlurryStep(targetReplacement, unlinkedLife.changes);
          return;
        }
        // A named gain joins its claiming flurry's own step, so its impact holds it
        // to that flurry's hits instead of the end of the flurry's whole beat; an
        // unnamed change keeps following the last flurry as a step of its own.
        const named = findUnlinkedLifeChanges(
          events,
          lifeWindowStart,
          segmentEnd,
          consumed,
          (source) => source !== undefined && claimantOf(source) === position,
        );
        const unnamed = findUnlinkedLifeChanges(
          events,
          lifeWindowStart,
          segmentEnd,
          consumed,
          (source) => source === undefined && position === lastPosition,
        );
        for (const index of named.indices) targetReplacement.skipIndices.add(index);
        for (const index of unnamed.indices) targetReplacement.skipIndices.add(index);
        if (named.indices.size > 0) joinFlurryStep(targetReplacement, named.changes);
        if (unnamed.indices.size > 0) targetReplacement.steps.push(buildLifeChangeStep(unnamed.changes));
      });
    }

    aggregatePosition = runEndPosition + 1;
  }

  return { replacements, fallbackBlockedIndices };
}

interface FallbackRun {
  nextIndex: number;
  step: AnimationStep;
  /** Events past `nextIndex` that this step also presents. */
  consumedIndices?: Set<number>;
}

interface EventRunCollapseRule {
  threshold: number;
  maxAnimatedUnits: number;
  unitLength: (events: GameEvent[], index: number) => number;
}

function tokenCreationUnitLength(events: GameEvent[], index: number): number {
  const event = events[index];
  const next = events[index + 1];
  if (event?.type === "TokenCreated") return 1;
  if (
    event?.type === "ZoneChanged" &&
    event.data.to === "Battlefield" &&
    next?.type === "TokenCreated" &&
    next.data.object_id === event.data.object_id
  ) {
    return 2;
  }
  return 0;
}

function sameTypeUnitLength(eventType: GameEvent["type"]): EventRunCollapseRule["unitLength"] {
  return (events, index) => (events[index]?.type === eventType ? 1 : 0);
}

const EVENT_RUN_COLLAPSE_RULES: EventRunCollapseRule[] = [
  {
    threshold: GROUPED_TOKEN_CREATION_THRESHOLD,
    maxAnimatedUnits: GROUPED_TOKEN_CREATION_THRESHOLD,
    unitLength: tokenCreationUnitLength,
  },
  {
    threshold: GROUPED_EVENT_RUN_THRESHOLD,
    maxAnimatedUnits: GROUPED_EVENT_RUN_THRESHOLD,
    unitLength: sameTypeUnitLength("CounterAdded"),
  },
  {
    threshold: GROUPED_EVENT_RUN_THRESHOLD,
    maxAnimatedUnits: GROUPED_EVENT_RUN_THRESHOLD,
    unitLength: sameTypeUnitLength("CounterRemoved"),
  },
];

function findCollapsedEventRun(
  events: GameEvent[],
  startIndex: number,
  pacingMultipliers: Record<PacingCategory, number>,
  rule: EventRunCollapseRule,
): FallbackRun | null {
  const effects: StepEffect[] = [];
  let unitCount = 0;
  let index = startIndex;

  while (index < events.length) {
    const unitLength = rule.unitLength(events, index);
    if (unitLength === 0) break;

    unitCount++;
    if (unitCount <= rule.maxAnimatedUnits) {
      for (let offset = 0; offset < unitLength; offset++) {
        effects.push(toEffect(events[index + offset], index + offset, pacingMultipliers));
      }
    }
    index += unitLength;
  }

  if (unitCount <= rule.threshold) return null;

  return {
    nextIndex: index,
    step: { effects, duration: stepDuration(effects) },
  };
}

function findCollapsedEventRunByRule(
  events: GameEvent[],
  startIndex: number,
  pacingMultipliers: Record<PacingCategory, number>,
): FallbackRun | null {
  for (const rule of EVENT_RUN_COLLAPSE_RULES) {
    const run = findCollapsedEventRun(events, startIndex, pacingMultipliers, rule);
    if (run) return run;
  }
  return null;
}

function matchingAdjacentDamageUnit(
  events: GameEvent[],
  index: number,
  playerId: number | null,
): {
  damage: Extract<GameEvent, { type: "DamageDealt" }>;
  damageIndex: number;
  consumed: number[];
  lifeIndex: number | undefined;
} | null {
  const leadingSideEffects: number[] = [];
  let firstIndex = index;

  while (isCombatDamageSideEffect(events[firstIndex])) {
    leadingSideEffects.push(firstIndex);
    firstIndex++;
  }

  const first = events[firstIndex];
  const interveningSideEffects: number[] = [];
  let nextIndex = firstIndex + 1;
  while (isCombatDamageSideEffect(events[nextIndex])) {
    interveningSideEffects.push(nextIndex);
    nextIndex++;
  }
  const next = events[nextIndex];

  // CR 120.3a: the engine reports a hit's life loss before its damage.
  if (first && next && isCombatPlayerDamage(next, playerId ?? undefined) && isLossOfHit(first, next)) {
    return {
      damage: next,
      damageIndex: nextIndex,
      consumed: [...leadingSideEffects, firstIndex, ...interveningSideEffects, nextIndex],
      lifeIndex: firstIndex,
    };
  }

  if (first && isCombatPlayerDamage(first, playerId ?? undefined)) {
    const trailingSideEffects: number[] = [];
    let sideEffectIndex = firstIndex + 1;
    while (
      isCombatDamageSideEffect(events[sideEffectIndex]) &&
      !isCombatPlayerDamage(events[sideEffectIndex + 1], playerId ?? undefined)
    ) {
      trailingSideEffects.push(sideEffectIndex);
      sideEffectIndex++;
    }
    return {
      damage: first,
      damageIndex: firstIndex,
      consumed: [...leadingSideEffects, firstIndex, ...trailingSideEffects],
      lifeIndex: undefined,
    };
  }

  return null;
}

/** Collapses a long run of hits on one player into a flurry. A hit in the run
 *  takes its loss out of `heldLosses` with it, so that loss is never dropped. */
function findFallbackRun(
  events: GameEvent[],
  startIndex: number,
  pacingMultipliers: Record<PacingCategory, number>,
  heldLosses: Map<number, StepEffect[]>,
  consumed: Set<number>,
): FallbackRun | null {
  const firstUnit = matchingAdjacentDamageUnit(events, startIndex, null);
  if (!firstUnit) return null;

  const playerId = playerDamageTarget(firstUnit.damage);
  const landedSourceIds: number[] = [];
  const stoppedSourceIds: number[] = [];
  const damageIndices: number[] = [];
  let totalDamage = 0;
  const lifeChanges: LifeChangeBuckets = new Map();
  let hitCount = 0;
  let index = startIndex;

  while (index < events.length) {
    const unit = matchingAdjacentDamageUnit(events, index, playerId);
    if (!unit) break;
    const { source_id, amount } = unit.damage.data;
    (amount === 0 ? stoppedSourceIds : landedSourceIds).push(source_id);
    damageIndices.push(unit.damageIndex);
    totalDamage += amount;
    if (unit.lifeIndex !== undefined) {
      addLifeChange(lifeChanges, events[unit.lifeIndex], unit.lifeIndex);
    }
    hitCount++;
    index += unit.consumed.length;
  }
  // Prevented hits farther on in this damage step belong to the same swarm (`withPreventedHits`).
  const apart = new Set<number>();
  for (let at = index; at < events.length && !endsDamage(events[at], true); at++) {
    const hit = events[at];
    if (consumed.has(at) || !isCombatPlayerDamage(hit, playerId) || hit.data.amount !== 0) continue;
    apart.add(at);
    stoppedSourceIds.push(hit.data.source_id);
    hitCount++;
  }

  if (hitCount < GROUPED_COMBAT_DAMAGE_THRESHOLD) return null;

  for (const damageIndex of damageIndices) {
    for (const loss of heldLosses.get(damageIndex) ?? []) {
      addLifeChange(lifeChanges, loss.event, loss.sourceEventOrder ?? 0);
    }
    heldLosses.delete(damageIndex);
  }

  const aggregateIndex = events.findIndex(
    (event, eventIndex) => eventIndex >= index && event.type === "CombatDamageDealtToPlayer",
  );
  const segmentEnd = aggregateIndex === -1 ? index - 1 : aggregateIndex - 1;
  const sourceIds = flurrySourceOrder(landedSourceIds, stoppedSourceIds);
  const presented = new Set(sourceIds);
  const unlinkedLife = findUnlinkedLifeChanges(
    events,
    index,
    segmentEnd,
    consumed,
    (source) => source === undefined || presented.has(source),
  );
  for (const [key, change] of unlinkedLife.changes) lifeChanges.set(key, change);

  return {
    nextIndex: index,
    consumedIndices: new Set([...unlinkedLife.indices, ...apart]),
    step: buildGroupedStep(
      playerId,
      sourceIds,
      totalDamage,
      hitCount,
      lifeChanges,
      groupedCombatDamageDuration(pacingMultipliers),
    ),
  };
}

/** The spells announced in `events` whose cast is still pending after them. */
function pausedSpellAnnouncements(events: GameEvent[], state: AnnouncementState | null | undefined): Set<number> {
  // The engine's is_pending mark is the whole test: an Assist prompt pauses a spell the has_pending_cast flag does not cover.
  const pending = pendingCastObjectId(state);
  if (pending === null) return new Set();
  const cast = new Set(events.flatMap((event) => (event.type === "SpellCast" ? [event.data.object_id] : [])));
  return new Set(
    events.flatMap((event) =>
      event.type === "StackPushed" && event.data.object_id === pending && !cast.has(event.data.object_id)
        ? [event.data.object_id]
        : [],
    ),
  );
}

/** A named lifelink gain (CR 120.3f): the change a lifelink source's damage causes. */
function isNamedGain({ event }: StepEffect): boolean {
  return event.type === "LifeChanged" && event.data.damage_source !== undefined && event.data.amount > 0;
}

/** The one ordering rule for every placement path: a named gain is never presented
 *  before an earlier-reported life change that can share its displayed total, whether
 *  that change was placed at once or held for a later flurry, fallback flurry or merge.
 *  If a later-reported gain lands first, the HUD discards the earlier reading
 *  when it eventually lands (`recordDisplayedLife` in animationStore).
 *
 *  Changes that can share a total: the same seat, and seats the engine's `shared_life`
 *  puts on one side (CR 810.9, Two-Headed Giant). With a pre-action snapshot
 *  (`preEventState`) that is the whole rule: a seat on no shared side has its own total, so
 *  a change on it, a gain included, is no ordering dependency. With no snapshot the pools are
 *  unknown, so the rule stays conservative: any other seat's gain (it may share a total the
 *  data does not show) is held back too, while another seat's loss is not. A gain found
 *  ahead of such a change moves to just after that change in its step, before any
 *  later-reported effect there. It only ever moves later, so it still follows its source's
 *  hits, and nothing is dropped. Only named gains move, so every other effect keeps its place. */
function holdNamedGainsInReportOrder(
  steps: AnimationStep[],
  preEventState: GameState | null | undefined,
): AnimationStep[] {
  const gains = steps
    .flatMap((step) => step.effects.filter(isNamedGain))
    .sort((a, b) => (a.sourceEventOrder ?? 0) - (b.sourceEventOrder ?? 0));
  if (gains.length === 0) return steps;

  const sides = preEventState?.derived?.shared_life ?? [];
  const sameSide = (a: number, b: number) => sides.some((side) => side.members.includes(a) && side.members.includes(b));

  let moved = false;
  for (const gain of gains) {
    const gainOrder = gain.sourceEventOrder;
    if (gain.event.type !== "LifeChanged" || gainOrder === undefined) continue;
    const gainSeat = gain.event.data.player_id;
    let ownStep = -1;
    let ownIndex = -1;
    let floorStep = -1;
    let floorIndex = -1;
    steps.forEach((step, stepIndex) => step.effects.forEach((other, effectIndex) => {
      if (other === gain) {
        ownStep = stepIndex;
        ownIndex = effectIndex;
        return;
      }
      if (other.event.type !== "LifeChanged" || other.sourceEventOrder === undefined) return;
      if (other.sourceEventOrder >= gainOrder) return;
      const { player_id, amount } = other.event.data;
      // The snapshot shows the pools: another seat on no shared side is independent. Without
      // it, only another seat's loss is known to be independent.
      const independent = player_id !== gainSeat && !sameSide(player_id, gainSeat);
      if (independent && (preEventState || amount <= 0)) return;
      floorStep = stepIndex;
      floorIndex = effectIndex;
    }));
    if (floorStep === -1 || ownStep > floorStep || (ownStep === floorStep && ownIndex > floorIndex)) continue;

    steps[ownStep].effects.splice(ownIndex, 1);
    // Just after the floor, ahead of any effect there that was reported after the gain, so a
    // later reading is never shown first (the HUD would drop the gain as stale).
    const destination = steps[floorStep].effects;
    const afterFloor = ownStep === floorStep ? floorIndex : floorIndex + 1;
    let at = destination.findIndex((effect, effectIndex) =>
      effectIndex >= afterFloor && effect.sourceEventOrder !== undefined && effect.sourceEventOrder > gainOrder);
    if (at === -1) at = destination.length;
    destination.splice(at, 0, gain);
    for (const step of [steps[ownStep], steps[floorStep]]) step.duration = stepDuration(step.effects);
    moved = true;
  }
  return moved ? steps.filter((step) => step.effects.length > 0) : steps;
}

interface TargetsIllegalReport {
  event: Extract<GameEvent, { type: "StackResolved" }>;
  index: number;
  stepIndex: number;
}

/** Attaches all-targets-illegal reports after every event is grouped, so a
 *  report never affects another event's grouping or any step's duration. */
function attachTargetsIllegalReports(
  events: GameEvent[],
  steps: AnimationStep[],
  reports: readonly TargetsIllegalReport[],
  pacingMultipliers: Record<PacingCategory, number>,
): AnimationStep[] {
  if (reports.length === 0) return steps;
  const claimedExits = new Set<GameEvent>();
  const exitForReport = new Map<TargetsIllegalReport, GameEvent>();
  for (const report of reports) {
    const objectId = report.event.data.object_id;
    let exit: GameEvent | undefined;
    for (let index = report.index - 1; index >= 0; index--) {
      const candidate = events[index];
      if (candidate.type === "ZoneChanged" && candidate.data.object_id === objectId
        && candidate.data.from === "Stack" && !claimedExits.has(candidate)) {
        exit = candidate;
        break;
      }
    }
    if (!exit) {
      for (let index = report.index + 1; index < events.length; index++) {
        const candidate = events[index];
        if (candidate.type === "ZoneChanged" && candidate.data.object_id === objectId
          && candidate.data.from === "Stack" && !claimedExits.has(candidate)) {
          exit = candidate;
          break;
        }
      }
    }
    if (exit) {
      claimedExits.add(exit);
      exitForReport.set(report, exit);
    }
  }

  const stepByEvent = new Map<AnimationEvent, AnimationStep>();
  for (const step of steps) {
    for (const effect of step.effects) {
      if (!stepByEvent.has(effect.event)) stepByEvent.set(effect.event, step);
    }
  }

  const effectFor = (report: TargetsIllegalReport): StepEffect => ({
    event: report.event,
    duration: 0,
    displayOnly: true,
    targetsIllegalPacing: pacingMultipliers.effects,
  });
  const effectsByStep = new Map<AnimationStep, StepEffect[]>();
  const trailing: StepEffect[] = [];
  for (const report of reports) {
    const exit = exitForReport.get(report);
    // A report with no exit (an ability's) rides in the step that follows it, so
    // it adds no beat before the commit. Only trailing reports get a step of
    // their own, which the dispatcher shows without waiting.
    const step = (exit ? stepByEvent.get(exit) : undefined) ?? steps[report.stepIndex];
    if (step) {
      let effects = effectsByStep.get(step);
      if (!effects) effectsByStep.set(step, effects = []);
      effects.push(effectFor(report));
    } else {
      trailing.push(effectFor(report));
    }
  }
  for (const [step, effects] of effectsByStep) {
    step.effects.unshift(...effects);
  }
  return trailing.length === 0 ? steps : [...steps, { effects: trailing, duration: 0 }];
}

// ---------------------------------------------------------------------------
// Main normalizer
// ---------------------------------------------------------------------------

export function normalizeEvents(
  reported: GameEvent[],
  options?: NormalizeEventsOptions,
): AnimationStep[] {
  const { events: played, prevented } = withPreventedHits(reported, options?.preEventState?.combat);
  // A regeneration shield consumed (CR 701.19a) shows as a ring, which the
  // dispatcher reads from the reported batch. It never closes or splits a beat.
  let events: GameEvent[] = played.filter((event) => event.type !== "Regenerated");
  // Pair a marker to the move it reports, not to an earlier tutor of the same
  // object. Gallery/replayed batches can also report the marker first.
  let pendingMoves = new Map<number, GameEvent>();
  let earlyMarkers = new Map<number, GameEvent>();
  let pairedMarkers = new Set<GameEvent>();
  let drawCueMoves = new Set<AnimationEvent>();
  let dealMoves = new Map<number, GameEvent[]>();
  let drawPlayers = new Map<number, number>();
  let uncounted: UncountedDraw[] = [];
  const pairDraws = () => {
    pendingMoves = new Map();
    earlyMarkers = new Map();
    pairedMarkers = new Set();
    drawCueMoves = new Set();
    dealMoves = new Map();
    drawPlayers = new Map();
    uncounted = [];
    for (const [index, event] of events.entries()) {
      if (isCardDrawMove(event)) {
        const id = event.data.object_id;
        const marker = earlyMarkers.get(id);
        if (marker) {
          earlyMarkers.delete(id);
          pairedMarkers.add(marker);
          drawCueMoves.add(event);
        } else {
          pendingMoves.set(id, event);
          const owner = drawOwner(options?.postEventState, options?.preEventState, id);
          if (owner !== undefined) {
            let moves = dealMoves.get(owner);
            if (!moves) dealMoves.set(owner, moves = []);
            moves.push(event);
          }
        }
      } else if (event.type === "ZoneChanged") {
        pendingMoves.delete(event.data.object_id);
      } else if (event.type === "CardDrawn") {
        const { object_id, player_id } = event.data;
        drawPlayers.set(object_id, player_id);
        const move = pendingMoves.get(object_id);
        if (move) {
          pendingMoves.delete(object_id);
          pairedMarkers.add(event);
          drawCueMoves.add(move);
        } else earlyMarkers.set(object_id, event);
      } else if (event.type === "CardsDrawn") {
        // Pregame emits one marker after each recipient's last card, not one per card.
        const moves = dealMoves.get(event.data.player_id);
        let remaining = event.data.count;
        // Moves a draw marker already cued are reported draws too: the count covers them.
        let covered = 0;
        while (moves?.length && remaining > 0) {
          const move = moves.pop()!;
          if (drawCueMoves.has(move)) {
            covered++;
            continue;
          }
          drawCueMoves.add(move);
          remaining--;
        }
        if (remaining > covered) {
          uncounted.push({
            index, owner: event.data.player_id, remaining: remaining - covered, handSlot: event.data.hand_slot,
          });
        }
      }
    }
  };
  events = withUnreportedMelds(events, options?.preEventState, options?.postEventState);
  pairDraws();
  // A viewer without access to a hand gets the count of a draw without the move: place its moves.
  const counted = withCountedDrawMoves(events, uncounted, options?.preEventState, options?.postEventState);
  if (counted !== events) {
    events = counted;
    pairDraws();
  }
  const pacingMultipliers = options?.pacingMultipliers ?? defaultPacingMultipliers();
  const departurePairs = pairBattlefieldDepartures(events);
  const repeats = repeatDepartures(events);
  // One band decision per combat hit, from the state before this batch.
  const strikeBands = new Map<GameEvent, CombatStrikeBand>();
  for (const event of events) {
    const band = combatStrikeBandForEvent(event, options?.preEventState);
    if (band) strikeBands.set(event, band);
  }
  const steps: AnimationStep[] = [];
  // Steps before this count lie behind a phase boundary that has no step of its own. A later
  // event never joins them: the boundary used to be the last step, and that kept a hit and a
  // later loss (an end-step life loss after combat damage) apart.
  let boundary = 0;
  const openStep = () => (steps.length > boundary ? steps[steps.length - 1] : undefined);
  let destructionTail: { step: AnimationStep; until: number } | null = null;
  // Losses waiting for the step of the hit that causes them, by that hit's index.
  // Whatever consumes a hit takes its losses into the same step.
  const heldLosses = new Map<number, StepEffect[]>();
  const { replacements: aggregateReplacements, fallbackBlockedIndices } = findAggregateReplacements(events, pacingMultipliers);
  const replacementByAggregateIndex = new Map(
    aggregateReplacements.map((replacement) => [replacement.aggregateIndex, replacement]),
  );
  // A meld already on the board was forged when it arrived: its report only
  // hides its delayed entry, and gets no step that would wait in silence. A
  // report the state after the update does not bear out has nothing to show.
  const before = options?.preEventState;
  const after = options?.postEventState;
  // Count across the update, not just the beat containing the arrival.
  const movedOnce = after && pacingMultipliers.effects > 0 && typeof document !== "undefined" ? new Map<ObjectId, boolean>() : undefined;
  const forged = new Set<number>();
  const refuted = new Set<number>();
  events.forEach((event, index) => {
    if (movedOnce && event.type === "ZoneChanged") {
      const id = event.data.object_id;
      movedOnce.set(id, !movedOnce.has(id));
    }
    if (event.type !== "Melded") return;
    // Refuted first: a meld gone again in this update leaves its cards' moves to show.
    if (after && !isMeldedPermanent(after, event.data.object_id)) refuted.add(index);
    else if (before && isMeldedPermanent(before, event.data.object_id)) forged.add(index);
  });
  const skipIndices = meldPresentedZoneChanges(events, refuted);
  for (const index of [...forged, ...refuted]) skipIndices.add(index);
  const announcements = pausedSpellAnnouncements(events, options?.announcementState);
  const targetsIllegalReports: TargetsIllegalReport[] = [];
  const combatStepHits = new Set<GameEvent>();
  const noncombatEffectHits = new Set<GameEvent>();
  /** What a flurry shows as prevented: a report's own amount when the flurry holds all of it, else its shares one by one. */
  const carryPrevented = (step: AnimationStep, indices: Iterable<number>) => {
    const shares = [...indices].flatMap((index) => prevented.get(events[index]) ?? []);
    if (shares.length === 0) return;
    const reports = new Set(shares.map(({ report }) => report));
    step.effects[0].prevented = reported
      .filter((report): report is Extract<GameEvent, { type: "DamagePrevented" }> =>
        report.type === "DamagePrevented" && reports.has(report))
      .flatMap((report) => {
        const amounts = shares.filter((share) => share.report === report).map(({ amount }) => amount);
        return amounts.length === report.data.hits?.length ? [report.data.amount] : amounts;
      });
  };
  for (const replacement of aggregateReplacements) {
    carryPrevented(replacement.steps[0], replacement.skipIndices);
    for (const index of replacement.skipIndices) skipIndices.add(index);
  }

  for (let index = 0; index < events.length; index++) {
    const event = events[index];
    if (endsDamage(event, true)) combatStepHits.clear();
    if (endsDamage(event, false)) noncombatEffectHits.clear();
    if (event.type === "DamageDealt") {
      (event.data.is_combat ? combatStepHits : noncombatEffectHits).add(event);
    }

    if (skipIndices.has(index)) {
      const replacement = replacementByAggregateIndex.get(index);
      if (replacement) steps.push(...replacement.steps);
      continue;
    }

    const collapsedRun = findCollapsedEventRunByRule(events, index, pacingMultipliers);
    if (collapsedRun) {
      steps.push(collapsedRun.step);
      index = collapsedRun.nextIndex - 1;
      continue;
    }

    const fallbackRun = fallbackBlockedIndices.has(index)
      ? null
      : findFallbackRun(events, index, pacingMultipliers, heldLosses, skipIndices);
    if (fallbackRun) {
      const inRun = Array.from({ length: fallbackRun.nextIndex - index }, (_, at) => index + at);
      carryPrevented(fallbackRun.step, [...inRun, ...(fallbackRun.consumedIndices ?? [])]);
      steps.push(fallbackRun.step);
      for (const consumed of fallbackRun.consumedIndices ?? []) skipIndices.add(consumed);
      index = fallbackRun.nextIndex - 1;
      continue;
    }

    if (event.type === "StackResolved" && event.data.outcome === "AllTargetsIllegal") {
      targetsIllegalReports.push({ event, index, stepIndex: steps.length });
      continue;
    }
    if (event.type === "CardDrawn") {
      if (!pairedMarkers.has(event)) {
        const audible: StepEffect = { event, duration: 0 };
        const step = openStep();
        if (step) step.effects.push(audible);
        else steps.push({ effects: [audible], duration: 0 });
      }
      continue;
    }
    if (event.type === "LandPlayed") {
      // Preserve the engine's land-play sound, not an empty beat before the
      // paired ZoneChanged can land on the committed board.
      const audible: StepEffect = { event, duration: 0 };
      const step = openStep();
      if (step) step.effects.push(audible);
      else steps.push({ effects: [audible], duration: 0 });
      continue;
    }
    const isAnnouncement = event.type === "StackPushed" && announcements.has(event.data.object_id);
    if (isNonVisualEvent(event) && !isAnnouncement) {
      // A skipped event that ended a beat still ends it: without its step, the
      // next source's life payment would merge into this one's.
      if (BEAT_ENDING_SILENT_EVENTS.has(event.type)) boundary = steps.length;
      continue;
    }

    const effect = toEffect(event, index, pacingMultipliers, strikeBands.get(event));
    const stopped = prevented.get(event);
    if (stopped) effect.prevented = stopped.map(({ amount }) => amount);
    if (event.type === "AbilityActivated" && event.data.stack_entry !== undefined) {
      effect.activationCopyPacing = options?.skipBoardMotion ? 0 : pacingMultipliers.effects;
    }
    if (isBoardFlightEvent(event, options?.postEventState)) {
      // The event decides the candidate stack-layout time; the presenter drops
      // it when the slide or flight is not actually shown. A cancelled cast's
      // flight is presentation-only after its commit, so its step has no wait.
      // No stack counts.
      const pace = options?.skipBoardMotion ? 0 : pacingMultipliers.effects;
      effect.boardFlightPacing = pace;
      // A cancelled cast commits at once and its return flight tails the commit:
      // keep the pacing for the flight, but reserve no stack-slide wait.
      if (event.type === "SpellCastCancelled") {
        effect.duration = 0;
      } else {
        const cue = stackSlideCue([effect]);
        effect.duration = cue ? Math.round((cue.delay + BOARD_STACK_SLIDE_MS) * pace) : 0;
      }
    }

    const departure = departurePairs.get(event);
    if (event.type === "CreatureDestroyed" || event.type === "PermanentSacrificed") {
      effect.reportedBattlefieldExit = departure?.move.data.to ?? null;
    }
    if (repeats.has(event)) effect.repeatDeparture = true;

    if (destructionTail && index <= destructionTail.until) {
      destructionTail.step.effects.push(effect);
      destructionTail.step.duration = stepDuration(destructionTail.step.effects);
      continue;
    }
    destructionTail = null;

    if (OWN_STEP_TYPES.has(event.type) || isAnnouncement) {
      steps.push({ effects: [effect], duration: effect.duration });
      continue;
    }

    // CR 120.3a: a hit's loss is reported before its damage and joins that hit's
    // step; merging it backward would show it with the PREVIOUS hit.
    if (event.type === "LifeChanged" && event.data.damage_source !== undefined && event.data.amount <= 0) {
      const hitIndex = events.findIndex(
        (other, otherIndex) => otherIndex > index && !skipIndices.has(otherIndex) && isLossOfHit(event, other),
      );
      if (hitIndex !== -1) {
        heldLosses.set(hitIndex, [...(heldLosses.get(hitIndex) ?? []), effect]);
        continue;
      }
    }

    // CR 120.3f: a named lifelink gain belongs with the hits of its own source,
    // never with whichever hit happens to be last. On the paths measured the engine
    // reports a gain after the hits of its source, so it joins the latest step
    // presenting one of them; the search takes no account of seats, because a hit
    // may land on any seat (a self-aimed lifelink hit gains and loses on one seat).
    // With no such step (a gain resumed after a choice, whose hits were reported by
    // an earlier action) it falls through to the merge below, nothing dropped.
    // Where it was placed is settled by `holdNamedGainsInReportOrder` after the loop.
    if (event.type === "LifeChanged" && event.data.damage_source !== undefined && event.data.amount > 0) {
      let hitStepIndex = -1;
      for (let stepIndex = steps.length - 1; stepIndex >= boundary && hitStepIndex === -1; stepIndex--) {
        if (steps[stepIndex].effects.some(({ event: other }) => isGainOfSource(event, other))) hitStepIndex = stepIndex;
      }
      if (hitStepIndex !== -1) {
        const hitStep = steps[hitStepIndex];
        hitStep.effects.push(effect);
        hitStep.duration = stepDuration(hitStep.effects);
        continue;
      }
    }

    if (departure?.move === event && canGroupDeparture(events, index, departure.reportIndex)) {
      // It joins a run of the same destructions, or starts its own.
      const lastStep = openStep();
      const run = lastStep?.effects.some(({ event: other }) => other.type === departure.report.type)
        && lastStep.effects.every(({ event: other }) => other.type === departure.report.type || leavesBattlefield(other) || libraryShuffle(other));
      if (lastStep && run) {
        lastStep.effects.push(effect);
        lastStep.duration = stepDuration(lastStep.effects);
      } else {
        steps.push({ effects: [effect], duration: effect.duration });
      }
      destructionTail = { step: steps[steps.length - 1], until: departure.reportIndex };
      continue;
    }

    const openLast = openStep();
    // A departure never starts with a grouped flurry: the flurry's hits land at its impact, so the
    // card must leave after that impact, as a step of its own.
    if (MERGE_TYPES.has(event.type) && openLast
        && !(leavesBattlefield(event) && openLast.effects.every(
          ({ event: previous }) => previous.type === "PowerToughnessChanged",
        ))
        && !(leavesBattlefield(event) && openLast.effects.some(
          ({ event: previous }) => previous.type === "GroupedDamageFlurry",
        ))) {
      const lastStep = openLast;
      lastStep.effects.push(effect);
      lastStep.duration = Math.max(lastStep.duration, effect.duration);
      continue;
    }

    // Only one card swings. Put the declared attacker first in the visual pair
    // even when the engine reports the blocker's damage first. Leave the engine
    // stream and the relative order of life readings alone.
    const pair = findCombatPairMatch(effect, steps, combatStepHits, noncombatEffectHits);
    if (pair) {
      const { previous, step } = pair;
      const attackers = options?.preEventState?.combat?.attackers;
      const first = previous.event;
      // Redirected damage can pair two attackers. Keep report order in a tie.
      const attackerSecond = event.type === "DamageDealt" && event.data.is_combat
        && first.type === "DamageDealt" && first.data.is_combat
        && attackers?.some((a) => a.object_id === event.data.source_id)
        && !attackers.some((a) => a.object_id === first.data.source_id);
      const lead = attackerSecond ? effect : previous;
      const reply = attackerSecond ? previous : effect;
      if (lead.strikeBand) reply.strikeBand = lead.strikeBand;
      else delete reply.strikeBand;
      reply.duration = lead.duration;
      if (attackerSecond) step.effects.splice(step.effects.indexOf(previous), 0, effect);
      else step.effects.push(effect);
      pair.step.duration = stepDuration(pair.step.effects);
      continue;
    }

    const losses = heldLosses.get(index);
    if (losses) {
      const effects = [effect, ...losses];
      steps.push({ effects, duration: stepDuration(effects) });
      continue;
    }

    const grouping = GROUPING_STRATEGIES.get(event.type);
    if (grouping && openLast && grouping(effect, openLast)) {
      const lastStep = openLast;
      lastStep.effects.push(effect);
      // The step was already the longest of its effects, so one more only needs comparing with it.
      lastStep.duration = Math.max(lastStep.duration, effect.duration);
      continue;
    }

    steps.push({ effects: [effect], duration: effect.duration });
  }

  const drawPace = options?.skipDrawMotion ? 0 : pacingMultipliers.effects;
  const pileArrivalPolicy = options?.pileArrivalPolicy;
  const pileArrivalDelivery = pileArrivalPolicy?.kind === "commit-owned" ? pileArrivalPolicy.delivery : undefined;
  const pileArrivals: NonNullable<StepEffect["pileArrival"]>[] = [];
  for (const step of steps) {
    for (const effect of step.effects) {
      if (isCardDrawMove(effect.event) && drawCueMoves.has(effect.event)) effect.drawSound = true;
    }
    if (!step.effects.some((effect) => effect.event.type === "ZoneChanged" || isDrawEffect(effect))) continue;
    const stepEvents = step.effects.map(({ event }) => event);
    const slots = step.effects.some(isDrawEffect)
      ? planCardDrawSlots(
          step.effects,
          (id) => drawOwner(options?.postEventState, options?.preEventState, id) ?? drawPlayers.get(id),
        )
      : undefined;
    const quiet = classifyQuietRemovals(stepEvents, departurePairs);
    for (const effect of step.effects) {
      if (isDrawEffect(effect)) {
        const slot = slots?.get(effect.event);
        if (slot) effect.drawFlight = cardDrawFlight(slot, drawPace);
        effect.duration = Math.round(CLASSIC_DRAW_FLIGHT_MS * drawPace) + (effect.drawFlight?.delayMs ?? 0);
      }
      if (effect.event.type !== "ZoneChanged") continue;
      // Played lands already own a board flight, including any drag release.
      if (after && options?.positions && pileArrivalPolicy?.kind !== "ordinary" && effect.boardFlightPacing === undefined
        && pileArrivals.length < PILE_ARRIVAL_BATCH_MAX && movedOnce?.get(effect.event.data.object_id)) {
        const pose = pileDeparturePose(effect.event, before, after, options.positions);
        if (pose) {
          effect.pileArrival = {
            from: pose, index: pileArrivals.length, size: 0,
            ...(pileArrivalDelivery && { delivery: pileArrivalDelivery }),
          };
          pileArrivals.push(effect.pileArrival);
          effect.boardFlightPacing = options?.skipBoardMotion ? 0 : pacingMultipliers.effects;
          effect.duration = 0;
        }
      }
      const removal = quiet.get(effect.event);
      effect.quietRemoval = removal ?? null;
      if (!removal) continue;
      const presentation = options?.quietRemovalPresentation;
      const pacing = presentation === "instant" ? 0 : pacingMultipliers.effects;
      const length = removal.look === "graveyard" && presentation === "webgl"
        ? QUIET_REMOVAL_FLIGHT_MS
        : QUIET_REMOVAL_BOX_MS;
      effect.quietRemovalPacing = pacing;
      effect.duration = Math.round((length + removal.staggerMs) * pacing);
    }
    step.duration = stepDuration(step.effects);
  }
  for (const slot of pileArrivals) slot.size = pileArrivals.length;
  // Last: it reads when each step starts.
  shareShieldTime(steps);

  return holdNamedGainsInReportOrder(
    attachTargetsIllegalReports(events, steps, targetsIllegalReports, pacingMultipliers),
    options?.preEventState,
  );
}
