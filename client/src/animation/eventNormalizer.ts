import type { GameEvent, GameState } from "../adapter/types";
import type { AnimationEvent, AnimationStep, PacingCategory, StepEffect } from "./types";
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
  "DamageCleared",
  "CardsDrawn",
  "CardDrawn",
  "PermanentTapped",
  "PermanentUntapped",
  "StackPushed",
  "StackResolved",
  // CR 701.17a: the paired ZoneChanged already animates the card leaving the
  // library — same reason CombatDamageDealtToPlayer is non-visual beside
  // DamageDealt. Without this a Mill 5 queues five extra empty steps.
  "Milled",
  // CR 714.2: same class as StackResolved — the chapter ability's own effects
  // are what the player sees; this event exists for meta-triggers.
  "SagaChapterAbilityResolved",
  // CR 603.2: bookkeeping for observer triggers, same class as
  // SagaChapterAbilityResolved; the observed ability's stack entry animates.
  "AbilityTriggered",
  "ReplacementApplied",
  "Regenerated",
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
]);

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
}

type AnnouncementState = Pick<GameState, "stack" | "has_pending_cast">;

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

type DestructionType = "CreatureDestroyed" | "PermanentSacrificed";

/** CR 701.24a: a library redirect may report its shuffle before the destruction completes. */
function libraryShuffle(event: AnimationEvent): boolean {
  return event.type === "PlayerPerformedAction" && event.data.action === "ShuffledLibrary";
}

/** The destruction or sacrifice whose move off the battlefield `events[index]`
 *  is (CR 701.8a / CR 701.21a): the engine reports the move just before it,
 *  with non-visual events and a library redirect's shuffle tail between.
 *  The move and its tail belong in the destruction's step, which
 *  shows where it went: a replacement (CR 614.1a) may have sent it elsewhere. */
function destructionOfMove(events: GameEvent[], index: number): { type: DestructionType; index: number } | null {
  const move = events[index];
  if (!leavesBattlefield(move)) return null;
  for (let nextIndex = index + 1; nextIndex < events.length; nextIndex++) {
    const next = events[nextIndex];
    if (isNonVisualEvent(next) || (move.data.to === "Library" && libraryShuffle(next))) continue;
    if ((next.type === "CreatureDestroyed" || next.type === "PermanentSacrificed")
      && next.data.object_id === move.data.object_id) return { type: next.type, index: nextIndex };
    return null;
  }
  return null;
}

/**
 * Finds an existing step that this DamageDealt event is the bidirectional pair of
 * (i.e., source and Object target are swapped), indicating a single attacker↔blocker
 * engagement. Scans all steps because the engine emits all attacker assignments
 * before any blocker assignments, so pairs are never adjacent in the event stream.
 *
 * Returns the already-present effect that slams, so a merged return can copy its
 * band and duration and never move the shared impact frame.
 */
function findCombatPairMatch(
  effect: StepEffect,
  steps: AnimationStep[],
): { step: AnimationStep; slamming: StepEffect } | null {
  if (effect.event.type !== "DamageDealt") return null;
  const { source_id, target } = effect.event.data;
  if (!("Object" in target)) return null;

  for (const step of steps) {
    for (const e of step.effects) {
      if (e.event.type !== "DamageDealt") continue;
      const prevTarget = e.event.data.target;
      if (
        e.event.data.source_id === target.Object &&
        "Object" in prevTarget &&
        prevTarget.Object === source_id
      ) {
        return { step, slamming: e };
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
  ["PowerToughnessChanged", sameEventTypeGrouping],
  ["CreatureDestroyed", sameTypeGrouping],
  ["PermanentSacrificed", sameTypeGrouping],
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
 */
function meldPresentedZoneChanges(events: GameEvent[]): Set<number> {
  const presented = new Set<number>();
  events.forEach((event, meldIndex) => {
    if (event.type !== "Melded") return;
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

function isDamageLifeLoss(
  event: GameEvent,
  playerId: number,
): event is Extract<GameEvent, { type: "LifeChanged" }> {
  return event.type === "LifeChanged" && event.data.player_id === playerId && event.data.amount < 0;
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

// The engine emits toxic counter replacement bookkeeping between the hit's
// life loss and DamageDealt. It is not a boundary in the life-first order.
function isLifeFirstDamageSideEffect(event: GameEvent | undefined): boolean {
  return isCombatDamageSideEffect(event) || event?.type === "ReplacementApplied";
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

function findAdjacentLifeChange(
  events: GameEvent[],
  damageIndex: number,
  segmentStart: number,
  segmentEnd: number,
  consumed: Set<number>,
  playerId: number,
): { lifeIndex: number; sideEffectIndices: number[] } | null {
  const previousSideEffects: number[] = [];
  for (let index = damageIndex - 1; index >= segmentStart; index--) {
    if (consumed.has(index)) continue;
    const event = events[index];
    if (isLifeFirstDamageSideEffect(event)) {
      previousSideEffects.push(index);
      continue;
    }
    if (isDamageLifeLoss(event, playerId)) {
      return { lifeIndex: index, sideEffectIndices: previousSideEffects };
    }
    break;
  }

  const nextSideEffects: number[] = [];
  for (let index = damageIndex + 1; index <= segmentEnd; index++) {
    if (consumed.has(index)) continue;
    const event = events[index];
    if (isCombatDamageSideEffect(event)) {
      nextSideEffects.push(index);
      continue;
    }
    if (isDamageLifeLoss(event, playerId)) {
      return { lifeIndex: index, sideEffectIndices: nextSideEffects };
    }
    break;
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
  lifeChanges: Map<number, AggregatedLifeChange>,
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
  ];

  for (const [lifePlayerId, change] of lifeChanges) {
    if (change.amount === 0) continue;
    effects.push({
      event: {
        type: "LifeChanged",
        data: { player_id: lifePlayerId, amount: change.amount, new_total: change.newTotal },
      },
      duration: EVENT_DURATIONS.LifeChanged,
      displayOnly: true,
      sourceEventOrder: change.sourceEventOrder,
    });
  }

  return { effects, duration: stepDuration(effects) };
}

/** One collapsed run's net life change for a player, plus the total carried by
 *  its final consumed `LifeChanged` event. A collapsed run replaces N events
 *  with one synthesized event, so it uses that final event's report — never a
 *  sum of amounts, which replacement effects can make diverge from the real
 *  sequence, or an earlier total when the final event came from a pre-field peer. */
interface AggregatedLifeChange {
  amount: number;
  /** `undefined` when the chronologically latest event came from a pre-field peer. */
  newTotal: number | undefined;
  sourceEventOrder: number;
}

function addLifeChange(
  changes: Map<number, AggregatedLifeChange>,
  playerId: number,
  amount: number,
  newTotal: number | undefined,
  sourceEventOrder: number,
): void {
  const previous = changes.get(playerId);
  changes.set(playerId, {
    amount: (previous?.amount ?? 0) + amount,
    newTotal: previous && previous.sourceEventOrder > sourceEventOrder ? previous.newTotal : newTotal,
    sourceEventOrder: Math.max(previous?.sourceEventOrder ?? -1, sourceEventOrder),
  });
}

function buildLifeChangeStep(lifeChanges: Map<number, AggregatedLifeChange>): AnimationStep {
  const effects: StepEffect[] = [];
  for (const [playerId, change] of lifeChanges) {
    if (change.amount === 0) continue;
    effects.push({
      event: {
        type: "LifeChanged",
        data: { player_id: playerId, amount: change.amount, new_total: change.newTotal },
      },
      duration: EVENT_DURATIONS.LifeChanged,
      displayOnly: true,
      sourceEventOrder: change.sourceEventOrder,
    });
  }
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

function findPositiveLifeChanges(
  events: GameEvent[],
  segmentStart: number,
  segmentEnd: number,
  consumed: Set<number>,
): { indices: Set<number>; changes: Map<number, AggregatedLifeChange> } {
  const indices = new Set<number>();
  const changes = new Map<number, AggregatedLifeChange>();
  for (let index = segmentStart; index <= segmentEnd; index++) {
    const event = events[index];
    if (consumed.has(index) || event.type !== "LifeChanged" || event.data.amount <= 0) continue;
    indices.add(index);
    addLifeChange(changes, event.data.player_id, event.data.amount, event.data.new_total, index);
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
    if (sourceAmounts.length < GROUPED_COMBAT_DAMAGE_THRESHOLD) continue;

    const playerId = event.data.player_id;
    const expectedAmounts = sourceAmountMap(sourceAmounts);
    const matchedDamageIndices = new Set<number>();
    const matchedLifeIndices = new Set<number>();
    const consumedLifeChanges = new Map<number, AggregatedLifeChange>();
    const runStartPosition = contiguousAggregateRunStart(aggregateIndices, aggregatePosition);
    const previousAggregateIndex = aggregateIndices[runStartPosition - 1] ?? -1;
    const segmentStart = previousAggregateIndex + 1;
    const segmentEnd = aggregateIndex - 1;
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
      const lifeChange = findAdjacentLifeChange(
        events,
        matchedIndex,
        segmentStart,
        segmentEnd,
        matchedLifeIndices,
        playerId,
      );
      for (const sideEffectIndex of sideEffectIndices) matchedLifeIndices.add(sideEffectIndex);
      if (lifeChange !== null) {
        matchedLifeIndices.add(lifeChange.lifeIndex);
        for (const sideEffectIndex of lifeChange.sideEffectIndices) matchedLifeIndices.add(sideEffectIndex);
        const lifeEvent = events[lifeChange.lifeIndex];
        if (lifeEvent.type === "LifeChanged") {
          addLifeChange(
            consumedLifeChanges,
            lifeEvent.data.player_id,
            lifeEvent.data.amount,
            lifeEvent.data.new_total,
            lifeChange.lifeIndex,
          );
        }
      }
    }

    if (matchedDamageIndices.size !== expectedAmounts.size) {
      for (let index = segmentStart; index < aggregateIndex; index++) {
        fallbackBlockedIndices.add(index);
      }
      continue;
    }

    const skipIndices = new Set<number>([aggregateIndex, ...matchedDamageIndices, ...matchedLifeIndices]);
    replacements.push({
      aggregateIndex,
      maxMatchedDamageIndex: Math.max(...matchedDamageIndices),
      skipIndices,
      steps: [
        buildGroupedStep(
          playerId,
          [...expectedAmounts.keys()],
          event.data.total_damage,
          sourceAmounts.length,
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
      const positiveLife = findPositiveLifeChanges(events, lifeWindowStart, segmentEnd, consumed);
      if (positiveLife.indices.size > 0) {
        const targetReplacement = runReplacements.length === 1
          ? runReplacements[0]
          : runReplacements[runReplacements.length - 1];
        for (const index of positiveLife.indices) targetReplacement.skipIndices.add(index);
        if (runReplacements.length === 1) {
          const groupedStep = targetReplacement.steps[0];
          for (const [playerId, change] of positiveLife.changes) {
            if (change.amount === 0) continue;
            groupedStep.effects.push({
              event: {
                type: "LifeChanged",
                data: { player_id: playerId, amount: change.amount, new_total: change.newTotal },
              },
              duration: EVENT_DURATIONS.LifeChanged,
              displayOnly: true,
              sourceEventOrder: change.sourceEventOrder,
            });
          }
          groupedStep.duration = stepDuration(groupedStep.effects);
        } else {
          targetReplacement.steps.push(buildLifeChangeStep(positiveLife.changes));
        }
      }
    }

    aggregatePosition = runEndPosition + 1;
  }

  return { replacements, fallbackBlockedIndices };
}

interface FallbackRun {
  nextIndex: number;
  step: AnimationStep;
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
  order: "either" | "life-first" = "either",
): {
  damage: Extract<GameEvent, { type: "DamageDealt" }>;
  consumed: number[];
  lifeDelta: number;
  lifeNewTotal: number | undefined;
  lifeEventOrder: number | undefined;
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
  const isInterveningSideEffect = first?.type === "LifeChanged"
    ? isLifeFirstDamageSideEffect
    : isCombatDamageSideEffect;
  while (isInterveningSideEffect(events[nextIndex])) {
    interveningSideEffects.push(nextIndex);
    nextIndex++;
  }
  const next = events[nextIndex];

  if (first?.type === "LifeChanged" && next && isCombatPlayerDamage(next, playerId ?? undefined)) {
    const targetPlayer = playerDamageTarget(next);
    if (isDamageLifeLoss(first, targetPlayer)) {
      return {
        damage: next,
        consumed: [...leadingSideEffects, firstIndex, ...interveningSideEffects, nextIndex],
        lifeDelta: first.data.amount,
        lifeNewTotal: first.data.new_total,
        lifeEventOrder: firstIndex,
      };
    }
  }

  if (order === "either" && first && isCombatPlayerDamage(first, playerId ?? undefined)) {
    const targetPlayer = playerDamageTarget(first);
    const trailingSideEffects: number[] = [];
    let lifeIndex = firstIndex + 1;
    while (
      isCombatDamageSideEffect(events[lifeIndex]) &&
      !isCombatPlayerDamage(events[lifeIndex + 1], playerId ?? undefined)
    ) {
      trailingSideEffects.push(lifeIndex);
      lifeIndex++;
    }
    const lifeEvent = events[lifeIndex];
    const consumed = [...leadingSideEffects, firstIndex, ...trailingSideEffects];
    if (lifeEvent && isDamageLifeLoss(lifeEvent, targetPlayer)) {
      return {
        damage: first,
        consumed: [...consumed, lifeIndex],
        lifeDelta: lifeEvent.data.amount,
        lifeNewTotal: lifeEvent.data.new_total,
        lifeEventOrder: lifeIndex,
      };
    }
    return { damage: first, consumed, lifeDelta: 0, lifeNewTotal: undefined, lifeEventOrder: undefined };
  }

  return null;
}

function findFallbackRun(
  events: GameEvent[],
  startIndex: number,
  pacingMultipliers: Record<PacingCategory, number>,
): FallbackRun | null {
  const firstUnit = matchingAdjacentDamageUnit(events, startIndex, null);
  if (!firstUnit) return null;

  const playerId = playerDamageTarget(firstUnit.damage);
  const sourceIds: number[] = [];
  let totalDamage = 0;
  const lifeChanges = new Map<number, AggregatedLifeChange>();
  let hitCount = 0;
  let index = startIndex;

  while (index < events.length) {
    const unit = matchingAdjacentDamageUnit(events, index, playerId);
    if (!unit) break;
    sourceIds.push(unit.damage.data.source_id);
    totalDamage += unit.damage.data.amount;
    if (unit.lifeEventOrder !== undefined) {
      addLifeChange(lifeChanges, playerId, unit.lifeDelta, unit.lifeNewTotal, unit.lifeEventOrder);
    }
    hitCount++;
    index += unit.consumed.length;
  }

  if (hitCount < GROUPED_COMBAT_DAMAGE_THRESHOLD) return null;

  const aggregateIndex = events.findIndex(
    (event, eventIndex) => eventIndex >= index && event.type === "CombatDamageDealtToPlayer",
  );
  const segmentEnd = aggregateIndex === -1 ? index - 1 : aggregateIndex - 1;
  const positiveLife = findPositiveLifeChanges(events, index, segmentEnd, new Set());
  for (const [lifePlayerId, change] of positiveLife.changes) {
    addLifeChange(lifeChanges, lifePlayerId, change.amount, change.newTotal, change.sourceEventOrder);
  }

  return {
    nextIndex: positiveLife.indices.size > 0 ? segmentEnd + 1 : index,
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
  if (!state?.has_pending_cast) return new Set();
  const spells = new Set(state.stack.filter((entry) => entry.kind.type === "Spell").map((entry) => entry.id));
  const cast = new Set(events.flatMap((event) => (event.type === "SpellCast" ? [event.data.object_id] : [])));
  return new Set(
    events.flatMap((event) =>
      event.type === "StackPushed" && spells.has(event.data.object_id) && !cast.has(event.data.object_id)
        ? [event.data.object_id]
        : [],
    ),
  );
}

// ---------------------------------------------------------------------------
// Main normalizer
// ---------------------------------------------------------------------------

export function normalizeEvents(
  events: GameEvent[],
  options?: NormalizeEventsOptions,
): AnimationStep[] {
  const pacingMultipliers = options?.pacingMultipliers ?? defaultPacingMultipliers();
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
  const { replacements: aggregateReplacements, fallbackBlockedIndices } = findAggregateReplacements(events, pacingMultipliers);
  const replacementByAggregateIndex = new Map(
    aggregateReplacements.map((replacement) => [replacement.aggregateIndex, replacement]),
  );
  const skipIndices = meldPresentedZoneChanges(events);
  const announcements = pausedSpellAnnouncements(events, options?.announcementState);
  for (const replacement of aggregateReplacements) {
    for (const index of replacement.skipIndices) skipIndices.add(index);
  }

  for (let index = 0; index < events.length; index++) {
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
      : findFallbackRun(events, index, pacingMultipliers);
    if (fallbackRun) {
      steps.push(fallbackRun.step);
      index = fallbackRun.nextIndex - 1;
      continue;
    }

    const event = events[index];
    const isAnnouncement = event.type === "StackPushed" && announcements.has(event.data.object_id);
    if (isNonVisualEvent(event) && !isAnnouncement) {
      if (event.type === "PhaseChanged" || event.type === "PhaseChangedFor") boundary = steps.length;
      continue;
    }

    const effect = toEffect(event, index, pacingMultipliers, strikeBands.get(event));

    if (destructionTail && index <= destructionTail.until) {
      destructionTail.step.effects.push(effect);
      destructionTail.step.duration = stepDuration(destructionTail.step.effects);
      continue;
    }
    destructionTail = null;

    // The engine reports each hit's results before DamageDealt. A following
    // loss can belong to the NEXT attacker (e.g. ordinary damage after infect),
    // so only a life-first unit can attach a life cue to a single hit.
    const damageUnit = event.type === "LifeChanged"
      ? matchingAdjacentDamageUnit(events, index, null, "life-first")
      : null;
    if (damageUnit?.lifeEventOrder !== undefined
      && damageUnit.consumed.every((eventIndex) => !skipIndices.has(eventIndex))) {
      // Every consumed event keeps its effect, including a poison counter
      // change between the life loss and the hit.
      const effects = damageUnit.consumed.map((eventIndex) =>
        eventIndex === index
          ? effect
          : toEffect(events[eventIndex], eventIndex, pacingMultipliers, strikeBands.get(events[eventIndex])),
      );
      steps.push({ effects, duration: stepDuration(effects) });
      index = Math.max(...damageUnit.consumed);
      continue;
    }

    if (OWN_STEP_TYPES.has(event.type) || isAnnouncement) {
      steps.push({ effects: [effect], duration: effect.duration });
      continue;
    }

    const destruction = destructionOfMove(events, index);
    if (destruction) {
      // It joins a run of the same destructions, or starts its own.
      const lastStep = openStep();
      const run = lastStep?.effects.some(({ event: other }) => other.type === destruction.type)
        && lastStep.effects.every(({ event: other }) => other.type === destruction.type || leavesBattlefield(other) || libraryShuffle(other));
      if (lastStep && run) {
        lastStep.effects.push(effect);
        lastStep.duration = stepDuration(lastStep.effects);
      } else {
        steps.push({ effects: [effect], duration: effect.duration });
      }
      destructionTail = { step: steps[steps.length - 1], until: destruction.index };
      continue;
    }

    const openLast = openStep();
    if (MERGE_TYPES.has(event.type) && openLast
        && !(leavesBattlefield(event) && openLast.effects.every(
          ({ event: previous }) => previous.type === "PowerToughnessChanged",
        ))) {
      const lastStep = openLast;
      lastStep.effects.push(effect);
      lastStep.duration = stepDuration(lastStep.effects);
      continue;
    }

    // DamageDealt: pair attacker↔blocker into the same step regardless of position,
    // since the engine emits all attacker assignments before all blocker assignments.
    const pair = findCombatPairMatch(effect, steps);
    if (pair) {
      // Only the first direction slams. The return carries the slamming effect's
      // band and duration so its own creature's power cannot move the impact frame.
      if (pair.slamming.strikeBand) effect.strikeBand = pair.slamming.strikeBand;
      else delete effect.strikeBand;
      effect.duration = pair.slamming.duration;
      pair.step.effects.push(effect);
      pair.step.duration = stepDuration(pair.step.effects);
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

  return steps;
}
