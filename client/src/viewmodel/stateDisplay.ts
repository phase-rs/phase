import type {
  AutoPassMode,
  GameState,
  Phase,
  PlayerId,
  TurnOwner,
  WaitingFor,
} from "../adapter/types.ts";
import { waitingPlayer } from "../hooks/usePlayerId.ts";

/**
 * Display-only projection of "who must act, what the game is waiting for, and
 * which buttons the dock should show". The engine remains the only authority:
 * this module reads `waiting_for`, `auto_pass`, `active_player`, `phase`,
 * `turn_number` and the engine-published `derived` facts
 * (`priority_decision_bindings`, `turn`) exactly as the client already receives
 * them, and never decides legality, turn order, or which action exists.
 *
 * It carries no copy of who acts for a prompt. The acting seat is
 * `waitingPlayer()`, the one client authority entry point, and a shared-team
 * priority window reads the engine's published `priority_decision_bindings`.
 * Only the opening-hand prompts are read from their own data: `pending` is the
 * engine's published roster of the seats still deciding. The compile-time
 * record below classifies every `WaitingFor` variant, so a new variant is a
 * build error until it is placed.
 */

export type DecisionId =
  | "priority"
  | "attackers"
  | "blockers"
  | "assignDamage"
  | "targets"
  | "payCost"
  | "mulligan"
  | "bottomCards"
  | "discard"
  | "chooseCards"
  | "choosePermanents"
  | "choosePlayers"
  | "order"
  | "castOrEnter"
  | "voteOrPiles"
  | "matchSetup"
  | "contest"
  | "decide";

/**
 * The one place every `WaitingFor` variant is classified. A variant added to
 * the union fails `tsc` here, so there is no second prose list to go stale.
 */
export const DECISION_BY_VARIANT: Record<WaitingFor["type"], DecisionId> = {
  Priority: "priority",
  ResolveAllConsent: "decide",
  ResolveAllReady: "decide",
  MeldPairChoice: "castOrEnter",
  MeldAttackTargetChoice: "targets",
  EntryAttackTargetChoice: "targets",
  ActivationCostOneOfChoice: "payCost",
  MulliganDecision: "mulligan",
  OpeningHandBottomCards: "bottomCards",
  ManaPayment: "payCost",
  ManaSourceSelection: "payCost",
  ChooseXValue: "payCost",
  PayAmountChoice: "payCost",
  TargetSelection: "targets",
  DeclareAttackers: "attackers",
  DeclareBlockers: "blockers",
  GameOver: "decide",
  ReplacementChoice: "decide",
  EntryControllerChoice: "choosePlayers",
  ReplacementDecisionOrder: "order",
  OrderTriggers: "order",
  CopyTargetChoice: "targets",
  ExploreChoice: "decide",
  ReturnAsAuraTarget: "targets",
  ChooseTokenHost: "targets",
  EquipTarget: "targets",
  CrewVehicle: "choosePermanents",
  StationTarget: "choosePermanents",
  SaddleMount: "choosePermanents",
  ScryChoice: "chooseCards",
  RippleRevealChoice: "chooseCards",
  RippleBottomOrder: "order",
  RevealUntilBottomOrder: "order",
  DigBottomOrder: "order",
  ArrangePlanarDeckTopChoice: "order",
  RedistributeLifeTotals: "decide",
  CoinFlipKeepChoice: "decide",
  DieKeepChoice: "decide",
  DigChoice: "chooseCards",
  DigRestSplitChoice: "chooseCards",
  SurveilChoice: "chooseCards",
  RevealChoice: "chooseCards",
  SearchChoice: "chooseCards",
  SearchPartitionChoice: "chooseCards",
  OutsideGameChoice: "chooseCards",
  ChooseOneOfBranch: "decide",
  TriggerTargetSelection: "targets",
  BetweenGamesSideboard: "matchSetup",
  BetweenGamesChoosePlayDraw: "matchSetup",
  ChooseStartingPlayer: "matchSetup",
  NamedChoice: "decide",
  OpponentGuess: "decide",
  SpellbookDraft: "chooseCards",
  DamageSourceChoice: "targets",
  ModeChoice: "castOrEnter",
  AbilityModeChoice: "castOrEnter",
  DiscardToHandSize: "discard",
  OptionalCostChoice: "payCost",
  CostTypeChoice: "payCost",
  SpliceOffer: "castOrEnter",
  DefilerPayment: "payCost",
  OrderCostReductions: "order",
  CastOffer: "castOrEnter",
  ModalFaceChoice: "castOrEnter",
  AlternativeCastChoice: "castOrEnter",
  MutateMergeChoice: "castOrEnter",
  CipherEncodeChoice: "choosePermanents",
  CastingVariantChoice: "castOrEnter",
  ChoosePermanentTypeSlot: "choosePermanents",
  MultiTargetSelection: "targets",
  MiracleReveal: "castOrEnter",
  PayCost: "payCost",
  BlightChoice: "payCost",
  PayManaAbilityMana: "payCost",
  ManaAbilityManaPayment: "payCost",
  ChooseManaColor: "payCost",
  CollectEvidenceChoice: "payCost",
  HarmonizeTapChoice: "payCost",
  OptionalEffectChoice: "decide",
  ResolutionOptionalPaymentChoice: "payCost",
  PairChoice: "choosePermanents",
  OpponentMayChoice: "choosePlayers",
  LoopShortcut: "decide",
  RespondToShortcut: "decide",
  PrecastCopyShortcutOffer: "decide",
  RespondToPrecastCopyShortcut: "decide",
  UnlessPayment: "payCost",
  UnlessPaymentChooseCost: "payCost",
  WardDiscardChoice: "discard",
  WardSacrificeChoice: "choosePermanents",
  UnlessBounceChoice: "choosePermanents",
  UnlessBlightChoice: "payCost",
  ChooseRingBearer: "choosePermanents",
  RevealUntilKeptChoice: "chooseCards",
  RepeatDecision: "decide",
  TopOrBottomChoice: "order",
  PopulateChoice: "targets",
  SecretAgendaChoice: "decide",
  CompanionReveal: "decide",
  ChooseLegend: "choosePermanents",
  CommanderZoneChoice: "decide",
  BattleProtectorChoice: "choosePlayers",
  TributeChoice: "decide",
  CombatTaxPayment: "payCost",
  UntapChoice: "choosePermanents",
  ChooseUntapSubset: "choosePermanents",
  ExertChoice: "choosePermanents",
  EnlistChoice: "choosePermanents",
  PhyrexianPayment: "payCost",
  AssignCombatDamage: "assignDamage",
  AssignBlockerDamage: "assignDamage",
  DistributeAmong: "assignDamage",
  MoveCountersDistribution: "decide",
  RemoveCountersChoice: "decide",
  ChooseFromZoneChoice: "chooseCards",
  BeholdChoice: "chooseCards",
  EmpowerJaceChoice: "choosePermanents",
  MemberOrderChoice: "order",
  LibraryTopArrangement: "order",
  ChooseDrawStepOrder: "order",
  EffectZoneChoice: "chooseCards",
  DrawnThisTurnTopdeckChoice: "chooseCards",
  RetargetChoice: "targets",
  ProliferateChoice: "targets",
  TimeTravelChoice: "targets",
  AssistChoosePlayer: "choosePlayers",
  AssistPayment: "payCost",
  ChooseObjectsSelection: "targets",
  ConniveDiscard: "discard",
  DiscardChoice: "discard",
  HeroEventChoice: "chooseCards",
  ManifestDreadChoice: "chooseCards",
  LearnChoice: "chooseCards",
  ClashChooseOpponent: "choosePlayers",
  ChooseFromZoneOpponentChooser: "choosePlayers",
  ChooseAnnouncingOpponent: "choosePlayers",
  ChooseGiftRecipient: "choosePlayers",
  ClashCardPlacement: "order",
  PhysicalContest: "contest",
  VoteChoice: "voteOrPiles",
  ChooseDungeon: "decide",
  ChooseDungeonRoom: "decide",
  SpecializeColor: "decide",
  ChooseRoomDoor: "decide",
  CategoryChoice: "choosePermanents",
  EachPlayerCopyChosenSelection: "choosePermanents",
  KeepWithinTotalPowerChoice: "choosePermanents",
  KeepExactPermanentsChoice: "choosePermanents",
  CopyRetarget: "targets",
  SeparatePilesChooseOpponent: "voteOrPiles",
  SeparatePilesPartition: "voteOrPiles",
  SeparatePilesChoice: "voteOrPiles",
};

export function decisionFor(waitingFor: WaitingFor | null): DecisionId | null {
  return waitingFor ? DECISION_BY_VARIANT[waitingFor.type] : null;
}

/**
 * Every seat the pending prompt expects to act, in prompt order. The seat comes
 * from `waitingPlayer`, never from a second per-variant table; the opening-hand
 * prompts publish every undecided seat in `pending`, which is read as data.
 * `PhysicalContest`, `ResolveAllReady` and `GameOver` have no submitting seat.
 */
export function waitingActors(waitingFor: WaitingFor | null): PlayerId[] {
  if (!waitingFor || waitingFor.type === "GameOver") return [];
  if (waitingFor.type === "MulliganDecision" || waitingFor.type === "OpeningHandBottomCards") {
    return [...new Set(waitingFor.data.pending.map((entry) => entry.player))];
  }
  if (waitingFor.type === "PhysicalContest" || waitingFor.type === "ResolveAllReady") return [];
  const seat = waitingPlayer(waitingFor);
  return seat === null ? [] : [seat];
}

/**
 * CR 805.5a + CR 723.5: the semantic decision owners the engine published for a
 * live priority window — every living teammate that still owes the decision,
 * each paired with its authorized actor. Empty when the engine collapsed the
 * list (an individual seat, or a teammate who already passed owes nothing), so
 * callers fall back to the prompt's own player.
 *
 * `WaitingFor::Priority` names only the parked representative. After that
 * representative passes, a 2HG teammate still owes the decision and no
 * `waitingFor` field names them, so the display reads this authority.
 */
export function publishedPriorityActors(
  gameState: GameState | null | undefined,
  waitingFor: WaitingFor | null,
): PlayerId[] {
  if (waitingFor?.type !== "Priority") return [];
  const bindings = gameState?.derived?.priority_decision_bindings;
  if (!bindings || bindings.length === 0) return [];
  return [...new Set(bindings.map((binding) => binding.semantic_owner))];
}

export type AutoPassKind =
  | "none"
  | "turnBoundary"
  | "myNextTurn"
  | "stackResolving";

/**
 * Classify the local player's armed auto-pass. `RecheckNoMeaningfulPriorityAction`
 * is the AI's internal policy session, not a human-owned UI state.
 */
export function autoPassKind(mode: AutoPassMode | null | undefined): AutoPassKind {
  if (!mode) return "none";
  if (mode.type === "UntilTurnBoundary") {
    return mode.until === "MyNextTurnStart" ? "myNextTurn" : "turnBoundary";
  }
  if (mode.policy === "RecheckNoMeaningfulPriorityAction") return "none";
  return "stackResolving";
}

export type LightTone = "emerald" | "rose" | "amber";

export type LightSide = "none" | "bottom" | "top" | "both";

export type Act = "me" | "them" | "both" | "auto" | "none";

export type StatusDisplay =
  | { kind: "none" }
  | { kind: "priority"; mine: boolean }
  | { kind: "decision"; decision: DecisionId; mine: boolean }
  | { kind: "mulligan"; mine: boolean }
  | { kind: "bottomCards"; mine: boolean; count: number }
  | { kind: "autoPass"; autoPass: Exclude<AutoPassKind, "none"> }
  | { kind: "matchSetup"; setup: "sideboard" | "choosePlayDraw" | "chooseStartingPlayer"; mine: boolean }
  | { kind: "contest" }
  | { kind: "resolveAllConsent"; mine: boolean };

export type DockDisplay =
  | { kind: "none" }
  | { kind: "priority"; mine: boolean; stack: boolean }
  | { kind: "attackers"; mine: boolean }
  | { kind: "blockers"; mine: boolean }
  | { kind: "assignDamage"; mine: boolean }
  | { kind: "autoPass"; autoPass: Exclude<AutoPassKind, "none"> }
  | { kind: "resolveAllConsent"; mine: boolean }
  | { kind: "decision"; decision: DecisionId; mine: boolean };

export interface StateDisplay {
  /**
   * The seat rendered at the bottom of the board (the perspective). Every
   * per-seat question — who pulses, which side the light takes — resolves
   * against this one value, never against the raw local seat: under CR 723
   * turn control they are different players, and mixing the two lights both
   * plates.
   */
  perspective: PlayerId;
  /** Seats the prompt expects to act, after local authority is applied. */
  actors: PlayerId[];
  act: Act;
  light: { side: LightSide; tone: LightTone };
  /**
   * `"none"` is a live turn with no active player (CR 800.4j): the seat
   * `active_player` names has left the game and the turn runs to completion.
   */
  turn: "beforeGame" | "none" | "mine" | "theirs";
  turnTone: "emerald" | "rose" | "neutral";
  turnPlayer: PlayerId | null;
  /**
   * CR 805.4a: the engine-published turn owner. Absent on a legacy wire path,
   * where `turnPlayer` alone answers; `null` on a live no-owner turn.
   */
  turnOwner: TurnOwner | null;
  /** Every seat the engine says shares the turn; a singleton when individual. */
  turnSeats: PlayerId[];
  /**
   * True when the rendered perspective is a teammate of the acting seat on a
   * shared turn: the turn reads as the team's, not an opponent's.
   */
  turnIsTeammate: boolean;
  phase: Phase;
  status: StatusDisplay;
  dock: DockDisplay;
  autoPass: AutoPassKind;
  spectating: boolean;
  /**
   * The seat whose ordinary priority window the shared pause measures, or
   * `null` when the pending prompt is not such a window. Independent of how
   * that window is presented: arming a local auto-pass recolours the light to
   * amber but does not replace the wait the table is still on, so cancelling
   * it must not restart the pause.
   */
  prioritySeat: PlayerId | null;
  /**
   * Whether an ordinary priority window has been held past the shared pause,
   * so its chrome (wash, plate pulse, light, status pill, playable glow) may
   * appear. Always true for every real decision; false until the game has
   * waited on the same seat for {@link PRIORITY_PAUSE_MS} (or
   * {@link OWN_PRIORITY_PAUSE_MS} when the bottom seat is the one acting).
   * `useStateDisplay` fills it from the one clock.
   */
  priorityPauseLit: boolean;
  /** True when this client may answer the prompt (or shares a mulligan). */
  mine: boolean;
}

export interface StateDisplayInput {
  gameState: GameState | null;
  waitingFor: WaitingFor | null;
  /** The seat the board renders at the bottom — `usePerspectivePlayerId()`. */
  perspective: PlayerId;
  canActLocal: boolean;
  autoPass: AutoPassMode | null | undefined;
  spectating: boolean;
}

const COMBAT_DECISIONS: Partial<Record<DecisionId, true>> = {
  attackers: true,
  blockers: true,
  assignDamage: true,
};

/**
 * Pure display model. No hooks, no store reads, no translation: UI layers
 * resolve the returned semantic fields to copy and CSS.
 */
export function stateDisplayFor({
  gameState,
  waitingFor,
  perspective,
  canActLocal,
  autoPass,
  spectating,
}: StateDisplayInput): StateDisplay {
  const phase = gameState?.phase ?? "Untap";
  const activePlayer = gameState?.active_player ?? null;
  const turnNumber = gameState?.turn_number ?? 0;
  const autoKind = spectating ? "none" : autoPassKind(autoPass);
  // The engine's published bindings name every unpassed owner on a shared-team
  // priority window; `waitingFor` names only the parked representative. Prefer
  // the live authority whenever it published one.
  const publishedActors = publishedPriorityActors(gameState, waitingFor);
  const semanticActors = publishedActors.length > 0
    ? publishedActors
    : waitingActors(waitingFor);

  // Turn-control answers: the semantic actor can be the controlled seat while
  // this client is the authorized submitter. The light follows who may act;
  // the step label follows raw `active_player`. Resolved against the rendered
  // perspective, so the controller's own plate is never treated as the actor.
  // When the engine published the shared-team owner list, it is the complete
  // authority: it includes the holder while they still owe the decision and
  // excludes every owner who already passed. Only the legacy/collapsed path
  // needs the local-authority fallback below.
  const bindingsAuthoritative = publishedActors.length > 0;
  let actors = semanticActors;
  if (
    !spectating
    && !bindingsAuthoritative
    && canActLocal
    && !semanticActors.includes(perspective)
  ) {
    actors = [perspective];
  }
  const localIsActor = !spectating && actors.includes(perspective);
  // `canActLocal` is derived from `waitingFor` alone, which still names a
  // representative who has passed. The published list is the authority there,
  // so it alone decides whether this client owns the decision.
  const mine = !spectating
    && (bindingsAuthoritative ? localIsActor : canActLocal || localIsActor);
  const pending = waitingFor != null && waitingFor.type !== "GameOver"
    && waitingFor.type !== "ResolveAllReady"
    && (actors.length > 0 || waitingFor.type === "PhysicalContest");
  const decision = decisionFor(waitingFor);
  const combat = decision != null && COMBAT_DECISIONS[decision] === true;
  const shared = actors.length > 1;
  // A prompt that requires the bottom seat to answer suspends the auto-pass
  // presentation: the decision itself owns the light and the dock. Combat has
  // its own surfaces and stays out of this. A stop control remains available.
  const forcedLocalDecision = localIsActor && !combat
    && decision != null && decision !== "priority";

  // CR 805.4a: the engine publishes who owns the turn (a seat or a shared
  // team). Resolve it against the rendered perspective exactly once; the label
  // never rebuilds team membership from the format. CR 800.4j: a PRESENT view
  // whose `owner` is null is a live turn whose active player left — no owner,
  // not a legacy save — so the label goes neutral instead of naming a seat
  // that is no longer a player.
  const engineTurn = gameState?.derived?.turn ?? null;
  const turnWithoutOwner = engineTurn !== null && engineTurn.owner === null;
  const turnOwner = engineTurn?.owner ?? null;
  const turnPlayer = turnWithoutOwner || turnNumber === 0 ? null : activePlayer;
  const turnSeats = turnWithoutOwner || turnNumber === 0
    ? []
    : turnOwner
      ? turnOwner.type === "Team" ? turnOwner.data : [turnOwner.data]
      : activePlayer != null ? [activePlayer] : [];
  const perspectiveIsTurnSeat = !spectating && turnPlayer != null
    && turnPlayer === perspective;
  const turnIsTeammate = !spectating && !perspectiveIsTurnSeat
    && turnSeats.includes(perspective);
  const turnIsMine = perspectiveIsTurnSeat || turnIsTeammate;
  const turn: StateDisplay["turn"] = turnNumber === 0
    ? "beforeGame"
    : turnWithoutOwner
      ? "none"
      : turnIsMine
        ? "mine"
        : "theirs";
  const turnTone: StateDisplay["turnTone"] = turn === "beforeGame" || turn === "none"
    ? "neutral"
    : turnIsMine ? "emerald" : "rose";

  let act: Act = "none";
  let light: StateDisplay["light"] = { side: "none", tone: "emerald" };

  if (pending) {
    if (waitingFor?.type === "PhysicalContest") {
      act = "both";
      light = { side: "both", tone: "amber" };
    } else if (autoKind !== "none" && !combat && !forcedLocalDecision) {
      act = "auto";
      light = { side: "bottom", tone: "amber" };
    } else if (spectating) {
      if (shared) {
        act = "both";
        light = { side: "both", tone: "amber" };
      } else if (actors[0] === perspective) {
        act = "me";
        light = { side: "bottom", tone: "rose" };
      } else {
        act = "them";
        light = { side: "top", tone: "rose" };
      }
    } else if (shared) {
      // A shared prompt keeps its amber treatment whoever answers it; only
      // the seats in `actors` pulse (see `seatAttentionTone`).
      act = "both";
      light = { side: "both", tone: "amber" };
    } else if (localIsActor) {
      act = "me";
      light = { side: "bottom", tone: "emerald" };
    } else {
      act = "them";
      light = { side: "top", tone: "rose" };
    }
  }

  let status: StatusDisplay = { kind: "none" };
  if (pending && waitingFor) {
    if (autoKind !== "none" && waitingFor.type === "Priority") {
      status = { kind: "autoPass", autoPass: autoKind };
    } else if (waitingFor.type === "ResolveAllConsent") {
      status = { kind: "resolveAllConsent", mine };
    } else if (waitingFor.type === "PhysicalContest") {
      status = { kind: "contest" };
    } else if (waitingFor.type === "BetweenGamesSideboard") {
      status = { kind: "matchSetup", setup: "sideboard", mine };
    } else if (waitingFor.type === "BetweenGamesChoosePlayDraw") {
      status = { kind: "matchSetup", setup: "choosePlayDraw", mine };
    } else if (waitingFor.type === "ChooseStartingPlayer") {
      status = { kind: "matchSetup", setup: "chooseStartingPlayer", mine };
    } else if (waitingFor.type === "MulliganDecision") {
      status = { kind: "mulligan", mine };
    } else if (waitingFor.type === "OpeningHandBottomCards") {
      status = {
        kind: "bottomCards",
        mine,
        count: waitingFor.data.pending.find((entry) => entry.player === perspective)?.count ?? 0,
      };
    } else if (waitingFor.type === "Priority") {
      status = { kind: "priority", mine };
    } else if (decision) {
      status = { kind: "decision", decision, mine };
    }
  }

  let dock: DockDisplay = { kind: "none" };
  const submits = !spectating && canActLocal;
  if (pending && waitingFor && !spectating) {
    if (
      autoKind !== "none"
      && !combat
      && !forcedLocalDecision
      && !(
        waitingFor.type === "Priority"
        && mine
        && autoKind !== "stackResolving"
        && (gameState?.stack.length ?? 0) > 0
      )
    ) {
      dock = { kind: "autoPass", autoPass: autoKind };
    } else if (waitingFor.type === "Priority") {
      // The dock offers controls to whoever may submit (`canActLocal`), never
      // to a seat only because it owes the decision: on a shared-team window a
      // representative who passed still submits though it is no longer
      // narrated as deciding, and an owner the engine authorized someone else
      // for does not. `mine` keeps the narration (status and light).
      dock = {
        kind: "priority",
        mine: submits,
        stack: (gameState?.stack.length ?? 0) > 0,
      };
    } else if (waitingFor.type === "DeclareAttackers") {
      dock = { kind: "attackers", mine: submits };
    } else if (waitingFor.type === "DeclareBlockers") {
      dock = { kind: "blockers", mine: submits };
    } else if (
      waitingFor.type === "AssignCombatDamage"
      || waitingFor.type === "AssignBlockerDamage"
      || waitingFor.type === "DistributeAmong"
    ) {
      dock = { kind: "assignDamage", mine: submits };
    } else if (waitingFor.type === "ResolveAllConsent") {
      // The consent answer is issued by the engine (`canActLocal`), and may go
      // to a seat other than the named representative.
      dock = { kind: "resolveAllConsent", mine: submits };
    } else if (
      waitingFor.type === "PhysicalContest"
      || waitingFor.type === "BetweenGamesSideboard"
      || waitingFor.type === "BetweenGamesChoosePlayDraw"
      || waitingFor.type === "ChooseStartingPlayer"
    ) {
      dock = { kind: "none" };
    } else if (decision) {
      dock = { kind: "decision", decision, mine: submits };
    }
  }

  return {
    perspective,
    actors,
    act,
    light,
    turn,
    turnTone,
    turnPlayer,
    turnOwner,
    turnSeats,
    turnIsTeammate,
    phase,
    status,
    dock,
    autoPass: autoKind,
    spectating,
    // The underlying wait, not the presentation: an armed auto-pass changes
    // `status` and `light` but leaves the seat the table is waiting on.
    prioritySeat: priorityWaitSeat(waitingFor),
    // `useStateDisplay` replaces this with the shared clock's answer.
    priorityPauseLit: true,
    mine,
  };
}

/**
 * The engine seat whose ordinary priority window a prompt is waiting on, or
 * `null` for any other prompt. This is the wait itself, not its presentation:
 * arming or cancelling an auto-pass recolours the table without replacing the
 * seat, so a pause keyed on it survives that and only a change of seat (or of
 * session) restarts it.
 */
export function priorityWaitSeat(waitingFor: WaitingFor | null): PlayerId | null {
  return waitingFor?.type === "Priority" ? waitingFor.data.player : null;
}

/** How long an ordinary priority window must last before opponent and
 *  auto-pass chrome may appear. A quick automatic pass never lights. */
export const PRIORITY_PAUSE_MS = 2000;

/** The pause for the bottom seat's own ordinary priority window. Shorter
 *  because that seat is the one acting: it should read as "your priority",
 *  not as a warning. */
export const OWN_PRIORITY_PAUSE_MS = 800;

/**
 * The pause an ordinary priority presentation needs, or `null` when the
 * pending prompt is a real decision (which is shown at once). Auto-pass uses
 * the long pause even though the bottom seat owns the presentation; a shared
 * ordinary window uses the short pause only when the bottom seat is an actor.
 */
export function priorityPauseThreshold(
  display: Pick<StateDisplay, "status" | "mine">,
): number | null {
  if (display.status.kind === "autoPass") return PRIORITY_PAUSE_MS;
  if (display.status.kind !== "priority") return null;
  return display.mine ? OWN_PRIORITY_PAUSE_MS : PRIORITY_PAUSE_MS;
}

/** Which turn tag a seat's plate and board carry, resolved against the same
 *  engine-authored `turnSeats` the status surfaces already use. */
export type TurnMarkerTag = "yours" | "theirs";

export interface TurnMarker {
  /** The seat shares the engine's current turn (every seat of a team turn). */
  active: boolean;
  /**
   * `"yours"` on the perspective's own seat and on a teammate sharing the
   * turn; `"theirs"` on an opposing active seat. `null` while spectating or
   * outside a live owned turn.
   */
  tag: TurnMarkerTag | null;
}

/**
 * One authority for the "lit board / big name" turn marker (style 1).
 *
 * Derived from the engine-published `turnSeats`/`turnOwner` through
 * `stateDisplayFor`, never from raw `active_player`, so a Two-Headed Giant
 * team turn lights every teammate seat and nothing else. A viewer who sits
 * in the owning team reads every seat of it as "yours", the representative
 * included; an opposing active seat reads "theirs".
 */
export function turnMarkerFor(
  display: Pick<StateDisplay, "turn" | "turnSeats" | "spectating">,
  perspective: PlayerId,
  playerId: PlayerId,
): TurnMarker {
  // `beforeGame` can still carry a seeded `active_player`; it is not a turn.
  const active = display.turn !== "beforeGame" && display.turnSeats.includes(playerId);
  if (!active) return { active: false, tag: null };
  if (display.spectating) return { active: true, tag: null };
  // Every seat of the owning team is the viewer's own when the viewer sits in
  // that team, the representative included; `turnIsTeammate` is false for the
  // representative and would tag the rest of its team "theirs".
  const yours = display.turnSeats.includes(perspective);
  return { active: true, tag: yours ? "yours" : "theirs" };
}

/**
 * Pulse tone for one rendered seat: emerald when the bottom seat is the actor,
 * rose when an opponent acts, amber when the decision is shared or the bottom
 * seat is auto-passing. `null` means the plate does not pulse.
 *
 * Resolved entirely against the display's rendered perspective, so exactly one
 * plate pulses under CR 723 turn control, and the amber auto-pass pulse stays
 * on the bottom plate instead of following the opponent who holds priority.
 *
 * An ordinary priority window (and the auto-pass presentation on it) is gated
 * by the one shared pause: a quick automatic pass lights nothing, in any tone.
 * Real decisions, including a shared one and a Physical Contest, light at once.
 */
export function seatAttentionTone(
  display: StateDisplay,
  playerId: PlayerId,
): LightTone | null {
  if (display.act === "none") return null;
  const pauseGated = display.status.kind === "priority"
    || display.status.kind === "autoPass";
  const lit = !pauseGated || display.priorityPauseLit;
  if (display.act === "both") {
    // A shared decision lights the seats that share it. A Physical Contest has
    // no submitting seat at all, so its shared light belongs to every area.
    return lit && (display.actors.length === 0 || display.actors.includes(playerId))
      ? "amber"
      : null;
  }
  if (display.act === "auto") {
    return lit && playerId === display.perspective ? "amber" : null;
  }
  if (display.spectating) {
    return lit && display.actors.includes(playerId) ? "rose" : null;
  }
  if (playerId === display.perspective) {
    return display.mine && lit ? "emerald" : null;
  }
  return lit && display.actors.includes(playerId) ? "rose" : null;
}
