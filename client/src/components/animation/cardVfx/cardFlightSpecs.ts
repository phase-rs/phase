import type { GameState, ManaColor, ObjectId, PlayerId, Zone } from "../../../adapter/types.ts";
import type { CardPose } from "./cardAnchors.ts";
import type { ArrivalArtAim } from "../../../animation/arrivalArt.ts";
import type { BoardFlightMode, BoardFlightTiming } from "../../../animation/boardMotion.ts";
import { isBoardFlightEvent, isPileArrival, isPileArrivalOrigin, PILE_ARRIVAL_BATCH_MAX } from "../../../animation/boardMotion.ts";
import { pendingCastObjectId } from "../../../viewmodel/pendingCast.ts";
import { libraryBack, objectBack, type BackPresentation } from "../../../services/sleeves.ts";
import { batchDelayMs } from "../../../animation/batchTiming.ts";
import { resolvingEntry } from "../../../animation/damageCause.ts";
import { EVENT_DURATIONS, type AnimationEvent } from "../../../animation/types.ts";
import { isCardDrawMove } from "../../../animation/cardDrawFlights.ts";
import {
  quietRemovalFor, type QuietRemovalTiming, QUIET_REMOVAL_DRAIN_MS, QUIET_REMOVAL_GROW,
  QUIET_REMOVAL_LEAD_MS, QUIET_REMOVAL_LIFT_MS, QUIET_REMOVAL_LIFT_PX,
} from "../../../animation/quietRemoval.ts";
import { quietRemovalSurfaces, type QuietRemovalVeilOptions } from "../../../animation/presenters/quietRemovalVeil.ts";
import type { DrawPresentation } from "../../../animation/presenters/types.ts";
import { resolvePileSeat } from "../../../viewmodel/gameStateView.ts";
import type { PresentingBounds } from "../../../utils/visibleRect.ts";
import {
  type AnimationImageSnapshot,
  visibleAnimationImageSnapshot,
} from "../ResolvedAnimationImage.tsx";

/** The zones a card flight can land in. Every per-destination table is keyed
 *  by this, so a new destination is a compile error until each has its entry. */
export type FlightDestination = Extract<Zone, "Stack" | "Battlefield" | "Graveyard" | "Hand" | "Library" | "Exile" | "Command">;

/** Where a card flight goes: from the card's surface in one zone to its own
 *  surface in another. `ownerId` locates per-player surfaces (hand, exile; library and
 *  graveyard unless the format shares them), which belong to the card's owner whoever controls it. */
export interface CardFlightRoute {
  from: Zone;
  to: FlightDestination;
  ownerId: PlayerId;
  libraryPileSeat?: PlayerId;
}

export function boardFlightMode(route: CardFlightRoute): BoardFlightMode | null {
  if (route.to === "Stack") return "cast";
  if (route.to === "Battlefield") return "resolve-permanent";
  if (route.from !== "Stack") return null;
  if (route.to === "Graveyard" || route.to === "Exile") return "resolve-spell";
  return "stack-transfer";
}

/** The zone changes a card flight presents, by origin. A move between zones
 *  that already have surfaces needs only its entry here. Casting is not a zone
 * change event: `castOf` routes it. Battlefield-to-graveyard only flies when
 * no destruction or sacrifice presents the move, outside this table. */
const FLIGHT_ZONE_CHANGES: { readonly [From in Zone]?: readonly FlightDestination[] } = {
  // CR 608.2n / CR 608.3: a resolving spell goes to the battlefield or its
  // owner's graveyard; a countered or bounced one to its hand, library or exile.
  Stack: ["Battlefield", "Graveyard", "Hand", "Library", "Exile", "Command"],
  // CR 121.1: a drawn card moves from the library to the hand; CR 701.17a: a
  // milled one to the graveyard. Effects also exile or put cards onto the battlefield.
  Library: ["Hand", "Graveyard", "Exile", "Battlefield"],
  // CR 305.1: a played land (or a card an effect puts onto the battlefield)
  // moves from the hand to the battlefield; CR 701.9a: a discarded card to the graveyard.
  Hand: ["Battlefield", "Graveyard", "Library", "Exile"],
  Graveyard: ["Hand", "Battlefield", "Library", "Exile"],
  Exile: ["Hand", "Battlefield", "Graveyard", "Library"],
  Battlefield: ["Hand", "Library"],
};

/** Whether a card flight presents a move from `from` to `to`. */
export function flightPresents(from: Zone, to: Zone): boolean {
  return FLIGHT_ZONE_CHANGES[from]?.some((destination) => destination === to) ?? false;
}

/** How a counter's ripple looks: water from a blue source, otherwise a pale
 *  disturbance with no water in it. */
export type RippleLook = "water" | "pale";

export function rippleLookFor(colors: readonly ManaColor[]): RippleLook {
  return colors.includes("Blue") ? "water" : "pale";
}

/** A counter's ripple travels to the spell it counters in this long, before pace. */
export const COUNTER_RIPPLE_MS = 380;
/** The countered spell washes out over this long once the ripple reaches it,
 *  before pace; then it leaves the stack. */
export const COUNTER_WASH_MS = 300;

/** How a front sweeping the board looks: a wave for a blue spell returning
 *  permanents to hand, light or smoke for a white or black one destroying them. */
export type SweepLook = "tsunami" | "light" | "smoke";

/** A front the resolving spell sends across the board, reaching each of the
 *  permanents it moves or destroys together in turn. */
export interface SweepSpec {
  look: SweepLook;
  /** The spell's controller, from whose side the front comes. */
  casterId: PlayerId;
  /** Every permanent the front reaches, this one among them. */
  memberIds: readonly ObjectId[];
}

/** CR 608.1 + CR 608.2c: the spell on top of the stack resolves, and its
 *  controller follows its instructions; a front sweeps the permanents one of
 *  them moves or destroys together, when there are several and the spell's
 *  colours give it a look. */
export function sweepOf(
  memberIds: readonly ObjectId[],
  lookFor: (colors: readonly ManaColor[]) => SweepLook | null,
  pre: GameState | null,
): SweepSpec | null {
  if (memberIds.length < 2 || !pre) return null;
  const entry = resolvingEntry(pre);
  const source = entry && pre.objects[entry.source_id];
  const look = source ? lookFor(source.color) : null;
  return entry && look ? { look, casterId: entry.controller, memberIds } : null;
}

const tsunamiLook = (colors: readonly ManaColor[]): SweepLook | null => (colors.includes("Blue") ? "tsunami" : null);

/** A blue spell returning several permanents to their owners' hands at once
 *  sends a wave over them. */
function tsunamiOf(route: CardFlightRoute, { pre, stepEvents }: CardFlightSpecContext): SweepSpec | null {
  if (route.from !== "Battlefield" || route.to !== "Hand") return null;
  const members = stepEvents.flatMap((event) =>
    event.type === "ZoneChanged" && event.data.from === "Battlefield" && event.data.to === "Hand"
      ? [event.data.object_id]
      : [],
  );
  return sweepOf(members, tsunamiLook, pre);
}

/** The most flights one batch sends (a mass mill or graveyard exile); the
 *  rest present Classic. */
export const FLIGHT_BATCH_MAX = 12;

export interface QuietFlightDrain {
  /** Already paced. The lead starts at the same cue as the drain. */
  delayMs: number;
  durationMs: number;
  riseMs: number;
  risePx: number;
  grow: number;
}

export interface RemovalFlightLifetime extends QuietRemovalVeilOptions {
  /** The board column's viewport box, which a non-hand quiet removal source must fit. */
  bounds?: PresentingBounds;
  onLanded?: () => void;
}

/** Board travel offered to WebGL only after the snapshot and, on the
 * battlefield, the stamped landing surface commit. Poses are viewport-local. */
export interface CommittedBoardFlight {
  artAim?: ArrivalArtAim;
  mode: BoardFlightMode;
  from: CardPose;
  timing?: BoardFlightTiming;
  aim: () => CardPose | null;
  signal: AbortSignal;
  complete: () => void;
  /** The card lands in an opponent's hand row: only Classic clips under their
   *  life plate and turns it as their resting cards are. */
  opponentRow?: boolean;
  /** Called once when the renderer draws the flight's first frame. */
  onFirstFrame?: () => void;
}

export interface CardFlightSpec {
  kind: "flight";
  objectId: ObjectId;
  /** The object whose surface the flight leaves from: the card itself, or the
   *  source a token comes out of. */
  sourceId: ObjectId;
  route: CardFlightRoute;
  /** CR 733.1: the flight returns an undone cast to its origin zone. It is
   *  cut when the hand surface changes, unlike other flights to the hand. */
  returnsCancelledCast?: true;
  /** The face the viewer may see before the event, from the engine's
   *  per-viewer visibility; `null` shows the card back. */
  startFace: AnimationImageSnapshot | null;
  /** The face the viewer may see after the event; `null` shows the card back. */
  endFace: AnimationImageSnapshot | null;
  startBack?: BackPresentation;
  endBack?: BackPresentation;
  /** The engine's colours for the card after the event, or `null` when the
   *  viewer may not see its face. */
  endColors: readonly ManaColor[] | null;
  /** The animation-speed multiplier every flight duration is scaled by. */
  pace: number;
  /** The owning step's scaled duration, which bounds face readiness. */
  owningStepMs: number;
  /** The snapshot the owning step animates (`QueuedStep.snapshotSeq`). */
  snapshotSeq: number;
  /** How long after presentation this flight leaves. Draws stagger per owner. */
  delayMs: number;
  /** Measured before commit; the layer re-aims at the actual slot afterwards. */
  draw?: DrawPresentation;
  board?: CommittedBoardFlight;
  removal?: RemovalFlightLifetime;
  drain?: QuietFlightDrain;
  /** The front that sets the card off when it reaches it, after `delayMs`;
   *  `null` when none does. */
  sweep: SweepSpec | null;
  /** An arrival past the batch cap: its landing cue plays without travel. */
  arrivalOnly?: boolean;
}

export interface CardFlightSpecContext {
  /** The committed state the event starts from. */
  pre: GameState | null;
  /** The state the event produces. */
  post: GameState | null;
  pace: number;
  owningStepMs: number;
  /** The snapshot the owning step animates (`QueuedStep.snapshotSeq`). */
  snapshotSeq: number;
  /** Every event in the owning step, in order. */
  stepEvents: readonly AnimationEvent[];
  draw?: DrawPresentation;
  quietRemoval?: QuietRemovalTiming | null;
  reportedBattlefieldExit?: Zone | null;
  /** The amounts of the shields a hit shows (`StepEffect.prevented`). */
  prevented?: readonly number[];
  quietRemovalPacing?: number;
  removalSignal?: AbortSignal;
  removalBounds?: PresentingBounds;
  onQuietRemovalLanded?: () => void;
}

/** The gap between consecutive flights of one zone change in a step, before pace. */
export const FLIGHT_STAGGER_MS = 90;

interface RoutedObject {
  objectId: ObjectId;
  sourceId: ObjectId;
  route: CardFlightRoute;
}

/** CR 601.2a: casting moves the card from where it is to the stack. The event
 *  announcing the cast (or, for a cast that completes in one step, the cast
 *  itself) starts the flight from the zone the card is cast from. */
function castOf(objectId: ObjectId, pre: GameState | null, post: GameState | null): RoutedObject | null {
  const before = pre?.objects[objectId];
  const from = before?.zone;
  const owner = post?.objects[objectId]?.owner;
  return from !== undefined && owner !== undefined && !before?.is_token
    && (from !== "Stack" || pendingCastObjectId(pre) === objectId)
    ? { objectId, sourceId: objectId, route: { from, to: "Stack", ownerId: owner } }
    : null;
}

function zoneChangeOf(event: AnimationEvent, post: GameState | null): RoutedObject | null {
  if (event.type !== "ZoneChanged" || event.data.from === null) return null;
  const { object_id: objectId, from } = event.data;
  const to = from === "Command" && isBoardFlightEvent(event, post)
    ? "Battlefield"
    : FLIGHT_ZONE_CHANGES[from]?.find((destination) => destination === event.data.to);
  const owner = post?.objects[objectId]?.owner;
  return to && owner !== undefined ? { objectId, sourceId: objectId, route: { from, to, ownerId: owner } } : null;
}

/** CR 111.1: an effect puts a token onto the battlefield; it comes out of the
 *  source that created it, when that source is a spell on the stack or a
 *  permanent. */
function tokenOf(objectId: ObjectId, sourceId: ObjectId, pre: GameState | null, post: GameState | null): RoutedObject | null {
  const from = pre?.objects[sourceId]?.zone;
  const owner = post?.objects[objectId]?.owner;
  return (from === "Stack" || from === "Battlefield") && owner !== undefined
    ? { objectId, sourceId, route: { from, to: "Battlefield", ownerId: owner } }
    : null;
}

/** CR 601.2a: whether a spell was announced in an earlier batch whose cast
 *  paused for a choice; it went to the stack at its announcement. */
function castAnnounced(objectId: ObjectId, pre: GameState | null): boolean {
  return pre?.stack.some((entry) => entry.id === objectId && entry.kind.type === "Spell") ?? false;
}

function routedObjectFor(event: AnimationEvent, pre: GameState | null, post: GameState | null): RoutedObject | null {
  switch (event.type) {
    case "SpellCast":
      return castAnnounced(event.data.object_id, pre) ? null : castOf(event.data.object_id, pre, post);
    case "StackPushed":
      return castOf(event.data.object_id, pre, post);
    case "SpellCastCancelled": {
      // CR 733.1: an undone cast returns its card from the stack placeholder to
      // its origin zone. A cast from outside the game has no zone to fly to.
      const { object_id: objectId, returned_to: returnedTo } = event.data;
      if (returnedTo === null || returnedTo === "Battlefield" || returnedTo === "Stack") return null;
      // The card's owner routes the return; the event's player is the caster,
      // who can differ from the owner (and is not a substitute for a missing
      // post state).
      const owner = post?.objects[objectId]?.owner;
      if (owner === undefined) return null;
      return { objectId, sourceId: objectId, route: { from: "Stack", to: returnedTo, ownerId: owner } };
    }
    case "TokenCreated":
      return tokenOf(event.data.object_id, event.data.source_id, pre, post);
    default:
      return zoneChangeOf(event, post);
  }
}

/** The flights of one step that leave one after another: one zone change's
 *  cards, one step's tokens. */
function batchKey(event: AnimationEvent): string | null {
  switch (event.type) {
    case "ZoneChanged":
      return `${event.data.from}>${event.data.to}`;
    case "TokenCreated":
      return event.type;
    default:
      return null;
  }
}

/** Where `event` falls in its step's batch of flights (see `batchKey`). */
function batchIndex(event: AnimationEvent, stepEvents: readonly AnimationEvent[]) {
  const key = batchKey(event);
  if (key === null) return { index: 0, size: 1 };
  let index = 0;
  let size = 0;
  for (const other of stepEvents) {
    if (batchKey(other) !== key) continue;
    if (other === event) index = size;
    size++;
  }
  return { index, size };
}

const pileBatches = new WeakMap<readonly AnimationEvent[], { post: GameState; slots: Map<AnimationEvent, number> }>();

/** The first twelve stamped arrivals share board slots across all pile routes. */
export function pileArrivalSlot(event: AnimationEvent, stepEvents: readonly AnimationEvent[], post: GameState) {
  let batch = pileBatches.get(stepEvents);
  if (batch?.post !== post) {
    const slots = new Map<AnimationEvent, number>();
    for (const other of stepEvents) {
      if (isPileArrival(other, post)) slots.set(other, slots.size);
    }
    pileBatches.set(stepEvents, batch = { post, slots });
  }
  const index = batch.slots.get(event) ?? 0;
  return index < PILE_ARRIVAL_BATCH_MAX ? { index, size: batch.slots.size || 1 } : null;
}

/** Non-draw batches compress their stagger into the step's first half. */
function delayFor({ index, size }: { index: number; size: number }, pace: number, owningStepMs: number) {
  return batchDelayMs(FLIGHT_STAGGER_MS, { index, size, stepMs: owningStepMs }, pace);
}

/** The card flight that presents `event`, or `null` when the event has no
 *  flight (it then presents Classic). A zero or negative pace has no flight,
 *  matching the step timers' instant mode. */
export function cardFlightSpecFor(event: AnimationEvent, context: CardFlightSpecContext): CardFlightSpec | null {
  const { pre, post, owningStepMs, snapshotSeq, stepEvents, removalBounds } = context;
  const quiet = quietRemovalFor(event, stepEvents, context.quietRemoval);
  const pace = context.pace * (quiet ? context.quietRemovalPacing ?? 1 : 1);
  if (!(pace > 0)) return null;
  if (event.type === "ZoneChanged" && quiet?.look === "graveyard") {
    const objectId = event.data.object_id;
    const before = pre?.objects[objectId];
    if (before?.zone !== "Battlefield") return null;
    const after = post?.objects[objectId];
    const startFace = visibleAnimationImageSnapshot(before);
    const endFace = after?.zone === "Graveyard" ? visibleAnimationImageSnapshot(after) : after ? null : startFace;
    const delayMs = quiet.staggerMs * pace;
    return {
      kind: "flight", objectId, sourceId: objectId,
      route: { from: "Battlefield", to: "Graveyard", ownerId: after?.owner ?? before.owner },
      startFace, endFace, endColors: endFace && after ? after.color : null,
      startBack: objectBack(pre, objectId), endBack: objectBack(post, objectId),
      pace, owningStepMs, snapshotSeq,
      delayMs: delayMs + QUIET_REMOVAL_LEAD_MS * pace,
      sweep: null,
      removal: {
        ...quietRemovalSurfaces("Battlefield", before, after),
        ...(removalBounds && { bounds: removalBounds }),
        signal: context.removalSignal,
        onLanded: context.onQuietRemovalLanded,
      },
      drain: {
        delayMs, durationMs: QUIET_REMOVAL_DRAIN_MS * pace,
        riseMs: QUIET_REMOVAL_LIFT_MS * pace, risePx: QUIET_REMOVAL_LIFT_PX, grow: QUIET_REMOVAL_GROW,
      },
    };
  }
  const routed = routedObjectFor(event, pre, post);
  if (!routed) return null;
  const drawEvent = context.draw !== undefined && isCardDrawMove(event);
  const drawTiming = drawEvent ? context.draw?.timing : undefined;
  const { route, objectId } = routed;
  const { to } = route;
  const stampedPileArrival = event.type === "ZoneChanged" && to === "Battlefield"
    && isPileArrivalOrigin(route.from) && event.data.record?.entered_incarnation != null;
  if (stampedPileArrival && (!post || !isPileArrival(event, post))) return null;
  const pileSlot = stampedPileArrival && post ? pileArrivalSlot(event, stepEvents, post) : null;
  const batch = drawTiming ? null : pileSlot ?? batchIndex(event, stepEvents);
  const cancelling = event.type === "SpellCastCancelled";
  const boardMode = (!stampedPileArrival || pileSlot) && isBoardFlightEvent(event, post) ? boardFlightMode(route) : null;
  const overCap = (drawTiming?.slotIndex ?? batch?.index ?? 0) >= FLIGHT_BATCH_MAX;
  const arrivalOnly = overCap && boardMode === "resolve-permanent" && event.type === "ZoneChanged";
  if ((overCap && !arrivalOnly) || drawTiming?.pace === 0) return null;
  const endObject = post?.objects[objectId];
  const before = pre?.objects[objectId];
  // A single resolution can move the card through a pile that never painted.
  const oldZone = before?.zone;
  const from = pileSlot && oldZone && (oldZone === "Battlefield" || isPileArrivalOrigin(oldZone)) ? oldZone : route.from;
  // Board arrivals have no step wait, but their post-commit flights still stagger.
  const flightStepMs = pileSlot ? EVENT_DURATIONS.ZoneChanged * pace : owningStepMs;
  // The board shows a permanent that enters face down (manifest, cloak) as its
  // back, so its flight shows no face on the way there either.
  const entersFaceDown = routed.route.to === "Battlefield" && endObject?.face_down === true;
  // A face-down board-flight card (morph/disguise) shows its back even when the engine
  // reveals its identity to the viewer (CR 708.5); only the viewer's visible face is drawn.
  // CR 733.1: a cancelled face-down cast keeps its back on the arrival too. The
  // card can be face up again where it returns (a morph cast from hand), and the
  // flight must not turn it over on the way.
  const endFace = entersFaceDown
    || (boardMode && routed.route.to === "Library")
    || (boardMode && endObject?.face_down === true)
    || (cancelling && before?.face_down === true)
    || ((quiet || (boardMode && routed.route.to !== "Stack")) && endObject?.zone !== routed.route.to)
      ? null : visibleAnimationImageSnapshot(endObject);
  // A token has no face before it exists; it comes out of its source already showing it.
  // CR 733.1: undoing the cast returns the spell to its origin zone. The departure
  // face comes from the viewer's pre-cancel state unless a face-down cast hides it.
  const startFace = cancelling
    ? (before?.face_down === true || endObject?.face_down === true)
      ? null
      : visibleAnimationImageSnapshot(before)
    : entersFaceDown
      || (drawEvent && !endFace)
      || ((quiet || boardMode) && before?.zone !== from)
      || (boardMode && (before?.face_down === true || endObject?.face_down === true))
      ? null
      : routed.sourceId === objectId ? visibleAnimationImageSnapshot(before) : endFace;
  const libraryPile = event.type === "ZoneChanged"
    ? (from === route.from ? event.data.record?.library_pile_seat : undefined)
      ?? (drawEvent || to === "Library" || (pileSlot && from === "Library")
        ? resolvePileSeat(pre, "library", route.ownerId) : undefined)
    : cancelling && to === "Library"
      ? resolvePileSeat(post ?? pre, "library", routed.route.ownerId)
      : post?.derived?.stack_library_pile_seats?.[objectId];
  const prePileBack = libraryBack(pre, libraryPile);
  const postPileBack = libraryBack(post, libraryPile);
  const startBack = from === "Library"
    ? prePileBack
    : objectBack(pre, routed.sourceId);
  const endBack = to === "Library"
    ? postPileBack
    : objectBack(post, objectId);
  const sweep = tsunamiOf(routed.route, context);
  return {
    kind: "flight",
    ...routed,
    route: libraryPile === undefined && from === route.from ? route : { ...route, from, ...(libraryPile !== undefined && { libraryPileSeat: libraryPile }) },
    ...(cancelling && { returnsCancelledCast: true as const }),
    startFace,
    endFace,
    startBack,
    endBack,
    endColors: endFace && endObject ? endObject.color : null,
    pace: pace * (drawTiming?.pace ?? 1),
    owningStepMs,
    snapshotSeq,
    ...(context.draw && { draw: context.draw }),
    ...(quiet && { removal: {
      ...quietRemovalSurfaces(from, before, endObject),
      ...(removalBounds && { bounds: removalBounds }),
      signal: context.removalSignal,
      onLanded: context.onQuietRemovalLanded,
    } }),
    // A swept card leaves when the front reaches it, not in its batch's turn.
    delayMs: quiet ? quiet.staggerMs * pace
      : drawTiming ? drawTiming.delayMs * pace : sweep || !batch ? 0 : delayFor(batch, pace, flightStepMs),
    sweep,
    ...(arrivalOnly && { arrivalOnly: true }),
  };
}
