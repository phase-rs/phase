import type { ManaColor, ObjectId, PlayerId, TargetRef } from "../../../adapter/types.ts";
import {
  type DamageCause,
  damageCauseOf,
  type ResolvingOrigin,
  resolvingSourceOf,
} from "../../../animation/damageCause.ts";
import type { AnimationEvent } from "../../../animation/types.ts";
import { pairBattlefieldDepartures, quietRemovalFor } from "../../../animation/quietRemoval.ts";
import { quietRemovalSurfaces } from "../../../animation/presenters/quietRemovalVeil.ts";
import { type AnimationImageSnapshot, paintedPermanentSnapshot, visibleAnimationImageSnapshot } from "../ResolvedAnimationImage.tsx";
import {
  type CardFlightSpec,
  type CardFlightSpecContext,
  type RemovalFlightLifetime,
  cardFlightSpecFor,
  flightPresents,
  type RippleLook,
  rippleLookFor,
  type SweepLook,
  type SweepSpec,
} from "./cardFlightSpecs.ts";
import type { CounterChange } from "./tallyEffects.ts";
import type { CardPose } from "./cardAnchors.ts";
import type { PresentingBounds } from "../../../utils/visibleRect.ts";

/** A permanent broken apart where it lies. */
export interface CardShatterSpec {
  kind: "shatter";
  /** The engine destruction source; null for a state-based destruction. */
  destroyerId: ObjectId | null;
  objectId: ObjectId;
  /** The face the viewer saw before the event; `null` shows the card back. */
  face: AnimationImageSnapshot | null;
  pace: number;
  owningStepMs: number;
  /** As `CardFlightSpec.snapshotSeq`. */
  snapshotSeq: number;
  /** The front that breaks it when it reaches it; `null` breaks it at once. */
  sweep: SweepSpec | null;
}

/** A permanent exiled or sacrificed from the battlefield, dissolving where it lies. */
export interface ExileDissolveSpec {
  kind: "dissolve";
  look: "exile" | "sacrifice";
  objectId: ObjectId;
  /** The face the viewer saw before the event; `null` shows the card back. */
  face: AnimationImageSnapshot | null;
  /** The permanent holding the card in exile (linked exile), if any. */
  holderId: ObjectId | null;
  pace: number;
  owningStepMs: number;
  /** As `CardFlightSpec.snapshotSeq`. */
  snapshotSeq: number;
  removal?: RemovalFlightLifetime & { delayMs: number };
}

/** A card VFX that happens to a permanent where it lies on the board. */
export type BoardEffectSpec = CardShatterSpec | ExileDissolveSpec;

/** Who a damage strike hits: a player at their HUD, or a permanent where it lies. */
export type DamageStrikeTarget =
  | { kind: "player"; playerId: PlayerId }
  | { kind: "permanent"; objectId: ObjectId; face: AnimationImageSnapshot | null };

/** A spell or ability's damage travelling from its source to its target. */
export interface DamageStrikeSpec {
  kind: "damage";
  /** The engine batch this strike belongs to, for its later death presentation. */
  snapshotSeq: number;
  cause: DamageCause;
  origin: ResolvingOrigin;
  target: DamageStrikeTarget;
  amount: number;
  /** All of it was prevented: the strike ends at the shield and marks nothing. */
  caught?: true;
  pace: number;
  owningStepMs: number;
  /** True while this hit has not landed. */
  awaited?(): boolean;
}

/** A creature's blow landing where its slam strikes; the slam itself is the
 *  DOM's, and a struck permanent's knockback is a `DamageKnockbackSpec`. */
export interface DamageBlowSpec {
  kind: "blow";
  /** Viewport point already selected for the slam and its damage number. */
  impactPosition?: { x: number; y: number };
  /** The striking creature; `null` for a flurry of hits from many. */
  sourceId: ObjectId | null;
  target: TargetRef;
  amount: number;
  pace: number;
  /** When the slam started, on the frame clock (`performance.now()`). */
  startMs: number;
  /** When the slam lands, after `startMs`, already paced. */
  impactDelayMs: number;
  /** Only a blow no slam draws has it: whether the hit still waits to be shown. */
  awaited?(): boolean;
}

/** A permanent a creature's slam strikes, rocking back from the blow; the
 *  slam itself is the DOM's. */
export interface DamageKnockbackSpec {
  kind: "knockback";
  objectId: ObjectId;
  /** The face the viewer saw before the event; `null` shows the card back. */
  face: AnimationImageSnapshot | null;
  /** The striking creature, lying over the struck one as its slam lands. */
  sourceId: ObjectId;
  amount: number;
  pace: number;
  owningStepMs: number;
  /** When the slam started, on the frame clock (`performance.now()`). */
  startMs: number;
  /** When the slam lands, after `startMs`, already paced. */
  impactDelayMs: number;
}

/** A counter's ripple, travelling from the countering spell or ability to the
 *  spell it counters. */
export interface CounterRippleSpec {
  kind: "ripple";
  origin: ResolvingOrigin;
  /** The countered spell or ability's stack entry. */
  targetId: ObjectId;
  look: RippleLook;
  pace: number;
}

/** A player's life total changing other than by damage a strike or blow shows. */
export interface LifeChangeSpec {
  kind: "life";
  playerId: PlayerId;
  /** Life gained (positive) or lost (negative). */
  amount: number;
  pace: number;
}

/** Counters put on a permanent or removed from it. */
export interface CounterChangeSpec {
  kind: "counter";
  objectId: ObjectId;
  counterType: string;
  change: CounterChange;
  count: number;
  pace: number;
}

/** A destruction or sacrifice a replacement sent elsewhere: its earlier zone
 *  change shows the move, and it presents Classic only if that did not. */
export interface CoveredSpec {
  kind: "covered";
  objectId: ObjectId;
}

/** What a started pile card calls back, and what it must keep off. */
export interface PileCardHooks {
  /** Its first frame is on the canvas. */
  onFirstFrame(): void;
  /** The layer dropped it, before or after that frame. */
  onLost(): void;
  /** It has played to its end. */
  onDone(): void;
  cancelled(): boolean;
  /** Viewport boxes it may not paint in, where any lie within its reach. */
  keepClear?: () => readonly PresentingBounds[];
}

/** Breaks or dissolves the card at `pose` (viewport px); false when the layer
 *  can no longer draw it. */
export type StartPileCard = (pose: CardPose, hooks: PileCardHooks) => boolean;

/** The one card shown leaving a pile. It breaks beside the pile, where no
 *  permanent lies, so the layer only prepares it and its owner starts it. */
export interface PileCardSpec {
  kind: "pileCard";
  look: "shatter" | "exile" | "sacrifice";
  /** The pile's card, whose surface the copy repeats. */
  source: HTMLElement;
  face: AnimationImageSnapshot | null;
  pace: number;
  owningStepMs: number;
  /** The face is loaded. The owner calls one of the two, once. */
  ready(start: StartPileCard, discard: () => void): void;
}

/** Everything the card VFX layer presents, by `kind`. */
export type CardVfxSpec =
  | CardFlightSpec
  | BoardEffectSpec
  | DamageStrikeSpec
  | DamageBlowSpec
  | DamageKnockbackSpec
  | CounterRippleSpec
  | LifeChangeSpec
  | CounterChangeSpec
  | CoveredSpec
  | PileCardSpec;


// CR 701.8a / CR 701.21a: a destroyed or sacrificed permanent moves to its
// owner's graveyard, unless a replacement (CR 614.1a) sends it elsewhere. Its
// move to exile then dissolves, and to a hand or library flies. A token so
// moved may have ceased to exist since (CR 111.7), so use the paired report,
// not where the object ended.
function coveredSpecFor(event: AnimationEvent, { pace, stepEvents, reportedBattlefieldExit }: CardFlightSpecContext): CoveredSpec | null {
  if (pace <= 0 || (event.type !== "CreatureDestroyed" && event.type !== "PermanentSacrificed")) return null;
  const objectId = event.data.object_id;
  const to = reportedBattlefieldExit === undefined
    ? pairBattlefieldDepartures(stepEvents).get(event)?.move.data.to ?? null
    : reportedBattlefieldExit;
  const presented = to === "Exile" || (to !== null && flightPresents("Battlefield", to));
  return presented ? { kind: "covered", objectId } : null;
}

// CR 701.21a + CR 111.7: sacrifice moves a permanent to its owner's graveyard;
// tokens cease to exist there. Both collapse where they lay on the battlefield.
function sacrificeSpecFor(
  event: AnimationEvent,
  { pre, pace, owningStepMs, snapshotSeq }: CardFlightSpecContext,
): ExileDissolveSpec | null {
  if (pace <= 0 || event.type !== "PermanentSacrificed") return null;
  const objectId = event.data.object_id;
  const object = pre?.objects[objectId];
  if (!object) return null;
  return {
    kind: "dissolve",
    look: "sacrifice",
    objectId,
    face: visibleAnimationImageSnapshot(object),
    holderId: null,
    pace,
    owningStepMs,
    snapshotSeq,
  };
}

// A black spell's destruction rolls over the board as smoke, and a white
// one's as light; a spell of both colours is smoke.
function destructionLook(colors: readonly ManaColor[]): SweepLook | null {
  if (colors.includes("Black")) return "smoke";
  return colors.includes("White") ? "light" : null;
}

// CR 701.8a: a destroyed permanent moves from the battlefield to its owner's
// graveyard; the shatter shows it breaking where it lay. A spell destroying
// several at once sweeps a front over them that breaks each in turn.
function cardShatterSpecFor(
  event: AnimationEvent,
  { pre, pace, owningStepMs, snapshotSeq, stepEvents }: CardFlightSpecContext,
): CardShatterSpec | null {
  if (pace <= 0 || event.type !== "CreatureDestroyed") return null;
  const objectId = event.data.object_id;
  const object = pre?.objects[objectId];
  if (!object) return null;
  const destroyerId = event.data.source_id;
  const source = destroyerId === null ? null : pre?.objects[destroyerId];
  const look = source ? destructionLook(source.color) : null;
  const destroyed = stepEvents.flatMap((other) =>
    other.type === "CreatureDestroyed" && other.data.source_id === destroyerId ? [other.data.object_id] : [],
  );
  return {
    kind: "shatter",
    destroyerId,
    objectId,
    face: visibleAnimationImageSnapshot(object),
    pace,
    owningStepMs,
    snapshotSeq,
    sweep: source && look && destroyed.length > 1 ? { look, casterId: source.controller, memberIds: destroyed } : null,
  };
}

// CR 701.13a: an exiled object moves to the exile zone; the dissolve shows a
// permanent leaving the battlefield that way. A permanent that exiled it and
// holds it (the engine's linked-exile view) is where its flakes go.
function exileDissolveSpecFor(
  event: AnimationEvent,
  { pre, post, pace, owningStepMs, snapshotSeq, stepEvents, quietRemoval, quietRemovalPacing, removalSignal, removalBounds, onQuietRemovalLanded }: CardFlightSpecContext,
): ExileDissolveSpec | null {
  if (pace <= 0 || event.type !== "ZoneChanged") return null;
  const { object_id: objectId, from, to } = event.data;
  if (from !== "Battlefield" || to !== "Exile") return null;
  const quiet = quietRemovalFor(event, stepEvents, quietRemoval);
  const timeScale = pace * (quiet ? quietRemovalPacing ?? 1 : 1);
  if (!(timeScale > 0)) return null;
  const object = pre?.objects[objectId];
  if (!object || (quiet && object.zone !== from)) return null;
  const links = Object.entries(post?.derived?.linked_exile_ids ?? {});
  const holder = links.find(([, exiled]) => exiled.includes(objectId))?.[0];
  return {
    kind: "dissolve",
    look: "exile",
    objectId,
    face: visibleAnimationImageSnapshot(object),
    holderId: holder === undefined ? null : Number(holder),
    pace: timeScale,
    owningStepMs,
    snapshotSeq,
    ...(quiet && { removal: {
      ...quietRemovalSurfaces(from, object, post?.objects[objectId]),
      ...(removalBounds && { bounds: removalBounds }),
      signal: removalSignal,
      delayMs: quiet.staggerMs * timeScale,
      onLanded: onQuietRemovalLanded,
    } }),
  };
}

function damageStrikeSpecFor(
  event: AnimationEvent,
  { pre, pace, owningStepMs, snapshotSeq, prevented }: CardFlightSpecContext,
): DamageStrikeSpec | null {
  if (pace <= 0 || event.type !== "DamageDealt") return null;
  const cause = damageCauseOf(event, pre);
  if (!cause) return null;
  const { target: ref, amount } = event.data;
  let target: DamageStrikeTarget;
  if ("Player" in ref) {
    target = { kind: "player", playerId: ref.Player };
  } else {
    const object = pre?.objects[ref.Object];
    if (!object) return null;
    target = { kind: "permanent", objectId: ref.Object, face: paintedPermanentSnapshot(object) };
  }
  const strike = { kind: "damage" as const, ...cause, target, pace, owningStepMs, snapshotSeq };
  // What was prevented sizes the strike that would have dealt it: the largest shield it shows.
  return amount === 0 && prevented && prevented.length > 0
    ? { ...strike, amount: Math.max(...prevented), caught: true }
    : { ...strike, amount };
}

// CR 701.6a: to counter a spell or ability is to cancel it, removing it from
// the stack. The ripple leaves from what counters it, as its damage would.
function counterRippleSpecFor(event: AnimationEvent, { pre, pace }: CardFlightSpecContext): CounterRippleSpec | null {
  if (pace <= 0 || event.type !== "SpellCountered") return null;
  const resolving = resolvingSourceOf(event.data.countered_by, pre);
  if (!resolving) return null;
  const { source, origin } = resolving;
  const look = rippleLookFor(source.color);
  return { kind: "ripple", origin, targetId: event.data.object_id, look, pace };
}

// CR 122.1: a counter is a marker placed on an object; it plays where the
// permanent it is put on or removed from lies.
function counterChangeSpecFor(event: AnimationEvent, { pace }: CardFlightSpecContext): CounterChangeSpec | null {
  if (pace <= 0) return null;
  switch (event.type) {
    case "CounterAdded":
    case "CounterRemoved": {
      const { object_id: objectId, counter_type: counterType, count } = event.data;
      const change = event.type === "CounterAdded" ? "added" : "removed";
      return { kind: "counter", objectId, counterType, change, count, pace };
    }
    default:
      return null;
  }
}

/** The card VFX presentation of `event`, or `null` when it has none (it then
 *  presents Classic). */
export function cardVfxSpecFor(event: AnimationEvent, context: CardFlightSpecContext): CardVfxSpec | null {
  return (
    cardFlightSpecFor(event, context) ??
    coveredSpecFor(event, context) ??
    sacrificeSpecFor(event, context) ??
    cardShatterSpecFor(event, context) ??
    exileDissolveSpecFor(event, context) ??
    damageStrikeSpecFor(event, context) ??
    counterRippleSpecFor(event, context) ??
    counterChangeSpecFor(event, context)
  );
}
