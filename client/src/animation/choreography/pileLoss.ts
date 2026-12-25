// ─── Part of a pile leaves ───
// A collapsed pile is one picture standing for many cards. When a step takes
// some of them and not all, one card marked with how many went slides out of
// the pile and leaves beside it; the pile stays, and its count goes down.
//
// The plan is made once per step, from that step's own events: which shown
// members of which pile leave, and how. Every departure it covers is shown by
// its pile's one card, so each is accounted for exactly once. Cards that part
// ways, and every rare case, keep main's own look.

import type { GameState, ObjectId, Zone } from "../../adapter/types.ts";
import { hexToRgb } from "../../components/animation/particleEffects.ts";
import { boardFlightEndpoint, handLandingLayer, permanentSurface } from "../../components/animation/cardVfx/cardAnchors.ts";
import type { FlightDestination } from "../../components/animation/cardVfx/cardFlightSpecs.ts";
import { type PileCardDeparture, pilePicture, planPileSlide, playPileSlide } from "../../components/animation/pileSlide.ts";
import { getPerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import {
  countPileLoss, goneFromPile, holdPilePicture, recordPileLoss, slidFromPile, usePileLossStore,
} from "../../stores/pileLossStore.ts";
import { type PresentingBounds, visibleRect } from "../../utils/visibleRect.ts";
import { skipsDrawMotion } from "../cardFlightTiming.ts";
import type { ChoreographyContext } from "../presenters/types.ts";
import { holdFlightVeil } from "../presenters/flightVeilHold.ts";
import { quietRemovalFor } from "../quietRemoval.ts";
import type { AnimationEvent, StepEffect } from "../types.ts";
import { getCardColors } from "../wubrgColors.ts";
import { visiblePreEventSnapshot } from "./snapshots.ts";

type Move = Extract<AnimationEvent, { type: "ZoneChanged" }>;

/** A rounded or turned tile may reach this far past its scroll box. */
const CLIP_SLACK_PX = 2;

/** A pair, stacked or not, keeps the look of single cards. */
const PILE_MIN = 3;

/** One card's departure, from its report, its move, or both. */
interface Departure {
  id: ObjectId;
  report?: "CreatureDestroyed" | "PermanentSacrificed";
  /** Where the engine says it went; `undefined` when the step does not say. */
  to?: Zone;
  move?: Move;
}

interface PileCue {
  moving: boolean;
  whenEnded(run: () => void): void;
}
interface StepPlan {
  departures: ReadonlyMap<ObjectId, Departure>;
  /** Each pile the step has reached: its cue, or `null` for main's own look. */
  piles: Map<HTMLElement, PileCue | null>;
  covered: Map<ObjectId, PileCue>;
}
const plans = new WeakMap<readonly StepEffect[], StepPlan>();

function departuresOf(step: readonly StepEffect[]): ReadonlyMap<ObjectId, Departure> {
  const events = step.map(({ event }) => event);
  const departures = new Map<ObjectId, Departure>();
  const at = (id: ObjectId) => {
    let departure = departures.get(id);
    if (!departure) departures.set(id, departure = { id });
    return departure;
  };
  for (const { event, reportedBattlefieldExit, repeatDeparture } of step) {
    if (repeatDeparture || (event.type !== "CreatureDestroyed" && event.type !== "PermanentSacrificed")) continue;
    const departure = at(event.data.object_id);
    departure.report = event.type;
    departure.to ??= reportedBattlefieldExit ?? undefined;
  }
  for (const { event, quietRemoval, repeatDeparture } of step) {
    if (repeatDeparture || event.type !== "ZoneChanged" || event.data.from !== "Battlefield" || event.data.to === "Battlefield") continue;
    const { object_id: id, to } = event.data;
    // Half of a death another step reports: that step shows it.
    if (to === "Graveyard" && !departures.has(id) && !quietRemovalFor(event, events, quietRemoval)) continue;
    const departure = at(id);
    departure.to = to;
    departure.move = event;
  }
  return departures;
}

function departingId({ event }: StepEffect): ObjectId | null {
  switch (event.type) {
    case "CreatureDestroyed":
    case "PermanentSacrificed":
      return event.data.object_id;
    case "ZoneChanged":
      return event.data.from === "Battlefield" ? event.data.object_id : null;
    default:
      return null;
  }
}

const FLIGHT_DESTINATIONS: readonly Zone[] = ["Hand", "Library", "Graveyard", "Command"];

/** How the shown card leaves: as its own zone move looks, broken for a death.
 *  Cards with the same `fate` leave alike, so one of them can stand for all. */
function lookOf({ id, report, to, move }: Departure, pre: GameState | null): { departure: PileCardDeparture; fate: string } | null {
  if (to === "Exile") return { departure: { look: "exile" }, fate: "exile" };
  if ((to === undefined || to === "Graveyard") && report) {
    const look = report === "CreatureDestroyed" ? "shatter" : "sacrifice";
    return { departure: { look }, fate: look };
  }
  const ownerId = pre?.objects[id]?.owner;
  if (ownerId === undefined || to === undefined || !FLIGHT_DESTINATIONS.includes(to)) return null;
  const route = {
    from: "Battlefield", to: to as FlightDestination, ownerId, libraryPileSeat: move?.data.record?.library_pile_seat,
  } as const;
  // An open hand drawer covers the board's hand: the card lands in it, or leaves where it rests.
  const layer = () => (to === "Hand" ? handLandingLayer(ownerId, "return") : undefined);
  return {
    departure: { look: "flight", to: () => boardFlightEndpoint(route, id, layer()) },
    fate: `${to} of ${ownerId}`,
  };
}

/** The one look all of `lost` share. Cards that part ways, and one whose exile
 *  leads to the permanent that holds it, keep main's own looks. */
function sharedLook(lost: readonly Departure[], pre: GameState | null): PileCardDeparture | null {
  const holders = Object.values(useAnimationStore.getState().animationNewState?.derived?.linked_exile_ids ?? {});
  if (lost.some(({ id }) => holders.some((held) => held.includes(id)))) return null;
  const [lead, ...others] = lost.map((departure) => lookOf(departure, pre));
  return lead && others.every((other) => other?.fate === lead.fate) ? lead.departure : null;
}

/** Whether `pile` shows whole: the card that slides out is drawn unclipped, so from a
 *  pile half scrolled out of its row it would start over the row's edge. */
function onScreen(pile: HTMLElement, { left, top, right, bottom }: PresentingBounds): boolean {
  const whole = pile.getBoundingClientRect();
  const box = visibleRect(pile, whole);
  const row = pile.closest("[data-card-swing-clip]")?.getBoundingClientRect();
  if (row && (whole.left < row.left - CLIP_SLACK_PX || whole.right > row.right + CLIP_SLACK_PX)) return false;
  if (box.width < whole.width - CLIP_SLACK_PX || box.height < whole.height - CLIP_SLACK_PX) return false;
  return Math.min(box.right, right) > Math.max(box.left, left) && Math.min(box.bottom, bottom) > Math.max(box.top, top);
}

function creaturesInCombat(pre: GameState | null): ReadonlySet<ObjectId> {
  const combat = pre?.combat;
  return new Set([
    ...(combat?.attackers ?? []).map(({ object_id }) => object_id),
    ...Object.keys(combat?.blocker_to_attacker ?? {}).map(Number),
  ]);
}

/** Records what `pile` loses in this step and shows it as one sliding card, or
 *  answers `null` where main's own look applies. */
function presentPile(
  pile: HTMLElement, plan: StepPlan, context: ChoreographyContext, pace: number, still: boolean,
): PileCue | null {
  const { snapshotSeq } = context;
  const members = (pile.dataset.groupedIds ?? "").split(/\s+/).filter(Boolean).map(Number);
  const present = members.filter((id) => !goneFromPile(id));
  // The step's own order decides whose departure the one card shows.
  const lost = [...plan.departures.values()].filter(({ id }) => present.includes(id));
  if (lost.length === 0) return null;
  const lostIds = lost.map(({ id }) => id);
  const survivors = present.filter((id) => !plan.departures.has(id));

  const { gameState: pre } = useGameStore.getState();
  const count = pile.closest("[data-group-visual]")?.querySelector<HTMLElement>("[data-permanent-count]");
  const slides = count && !count.textContent?.includes("∞") && present.length >= PILE_MIN && survivors.length > 0
    && onScreen(pile, context.classic.presentingBounds());
  const departure = slides ? sharedLook(lost, pre) : null;
  const representative = Number(pile.dataset.permanentCard);
  const face = visiblePreEventSnapshot(representative);
  const colors = face ? pre?.objects[representative]?.color ?? [] : [];
  // The number counts the whole row where the pile stands for one.
  const { departedIds } = usePileLossStore.getState();
  const offNow = members.filter((id) => !departedIds.has(id) && !survivors.includes(id)).length;
  const remaining = Number(count?.textContent?.replace("×", "")) - offNow;
  // Measured before anything is recorded: a board that cannot be measured keeps main's look.
  const slide = count && departure ? planPileSlide({
    pile, count, lost: lost.length, remaining, departure, face, still, pace, context,
    color: colors.length > 0 ? hexToRgb(getCardColors(colors)[0]) : undefined,
    inCombat: creaturesInCombat(pre),
  }) : null;

  // Whoever shows it, the card is gone from the pile on screen.
  recordPileLoss(snapshotSeq, lostIds, slide !== null);
  const gone = members.filter(goneFromPile);
  if (!slide) {
    // A number that has already gone down keeps up; otherwise main's stands until the commit.
    if (members.some((id) => departedIds.has(id))) countPileLoss(snapshotSeq, gone);
    return null;
  }
  holdPilePicture(snapshotSeq, survivors, pilePicture(pile));
  const callbacks: (() => void)[] = [];
  let ended = false;
  const cue: PileCue = {
    moving: !still,
    whenEnded: (run) => {
      if (ended) run();
      else callbacks.push(run);
    },
  };
  // The step commits before a copy flying to the viewer's hand has landed: the card must not show in
  // both places. Only where a copy flies; another player's hand shows nothing about the card.
  const viewer = getPerspectivePlayerId();
  const landing = !still && slide.rest
    ? lostIds.filter((id) => plan.departures.get(id)?.to === "Hand" && pre?.objects[id]?.owner === viewer)
      .map((id) => holdFlightVeil(id, "Hand"))
    : [];
  playPileSlide(slide, {
    onDepart: () => countPileLoss(snapshotSeq, gone),
    onFinish: () => {
      ended = true;
      for (const release of landing) release();
      for (const run of callbacks) run();
    },
  });
  for (const id of lostIds) plan.covered.set(id, cue);
  return cue;
}

/** Presents `effect` as part of its pile's loss and answers what `presentEffect`
 *  answers, or `null` when main's own presentation applies. */
export function presentPileLoss(
  effect: StepEffect, context: ChoreographyContext, quiet: boolean, effectPace: number,
): boolean | null {
  const id = departingId(effect);
  // The pile on screen lost this card the first time it left; what returned and leaves again is not in it.
  if (id === null || effect.repeatDeparture) return null;
  const still = context.reduceMotion === true || skipsDrawMotion();
  // Reduced motion paces a quiet departure at zero; its still number runs on the step's own pace.
  const pace = still && !(effectPace > 0) ? context.pace : effectPace;
  if (!(pace > 0) || usePreferencesStore.getState().animationSpeedMultiplier <= 0
    || context.presentationLifetime?.aborted || document.hidden) return null;
  let plan = plans.get(context.stepEffects);
  if (!plan) {
    plan = { departures: departuresOf(context.stepEffects), piles: new Map(), covered: new Map() };
    plans.set(context.stepEffects, plan);
  }
  let cue = plan.covered.get(id);
  if (!cue) {
    // The report of a card that an earlier step's slide already stood for.
    if (slidFromPile(context.snapshotSeq, id)) return !quiet;
    if (!plan.departures.has(id)) return null;
    const pile = permanentSurface(id);
    if (!pile?.dataset.groupedIds) return null;
    if (!plan.piles.has(pile)) plan.piles.set(pile, presentPile(pile, plan, context, pace, still));
    cue = plan.covered.get(id);
    if (!cue) return null;
  }
  if (!quiet) return true;
  // Under reduced motion main waits for no quiet departure, and the still number needs no wait either.
  if (!cue.moving) return false;
  const ended = context.trackQuiet?.(effect);
  if (ended) cue.whenEnded(ended);
  return true;
}
