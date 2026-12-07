import type {
  AutoPassMode,
  GameState,
  PlayerId,
  TurnOwner,
  WaitingFor,
} from "../adapter/types.ts";
import { waitingPlayer } from "../hooks/usePlayerId.ts";

/**
 * Display-only projection of "who must act" for the table wash and the shared
 * priority pause. The engine remains the only authority: this module reads
 * `waiting_for`, `auto_pass` and the engine-published `derived` facts
 * (`priority_decision_bindings`) exactly as the client already receives them,
 * and never decides legality, turn order, or which action exists. Whether this
 * client may submit is the caller's `canActLocal` (the engine's own answer);
 * the prompt's named owners only narrate who the table is waiting on.
 *
 * It carries no copy of who acts for a prompt. The acting seat is
 * `waitingPlayer()`, the one client authority entry point, and a shared-team
 * priority window reads the engine's published `priority_decision_bindings`.
 * Only the opening-hand prompts are read from their own data: `pending` is the
 * engine's published roster of the seats still deciding. The compile-time
 * record below classifies every `WaitingFor` variant, so a new variant is a
 * build error until it is placed.
 *
 * Only what a mounted surface reads lives here: `act` and `light` for the
 * board wash, `autoPass` for the action button, and the priority pause. Status
 * text, the action dock, turn marks and plate pulses stay on their existing
 * owners until those surfaces move onto this model.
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
  autoPass: AutoPassKind;
  spectating: boolean;
  /**
   * Whose turn it is, resolved once against the rendered perspective.
   * `"beforeGame"` covers the pregame procedure (CR 103.5, CR 103.8): the
   * engine publishes no turn owner until the opening hands are settled.
   * `"none"` is a live turn with no active player (CR 800.4j): the seat
   * `active_player` names has left the game and the turn runs to completion.
   */
  turn: "beforeGame" | "none" | "mine" | "theirs";
  turnTone: "emerald" | "rose" | "neutral";
  /**
   * CR 805.4a: the engine-published turn owner. `null` before the game, on a
   * no-owner turn and on a wire path that predates the field.
   */
  turnOwner: TurnOwner | null;
  /** Every seat the engine says shares the turn; a singleton when individual. */
  turnSeats: PlayerId[];
  /**
   * True when the rendered perspective is a teammate of the acting seat on a
   * shared turn: the turn reads as the team's, not an opponent's.
   */
  turnIsTeammate: boolean;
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
  /**
   * True when this client may answer the prompt AND the prompt names this
   * seat: the bottom seat is the one acting. A named seat the engine gave no
   * submission to (a controlled player, CR 723.5) is not.
   */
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
  const autoKind = spectating ? "none" : autoPassKind(autoPass);
  const turnDisplay = turnDisplayFor(gameState, waitingFor, perspective, spectating);
  // The engine's published bindings name every unpassed owner on a shared-team
  // priority window; `waitingFor` names only the parked representative. Prefer
  // the live authority whenever it published one.
  const publishedActors = publishedPriorityActors(gameState, waitingFor);
  const semanticActors = publishedActors.length > 0
    ? publishedActors
    : waitingActors(waitingFor);

  // Turn-control answers: the semantic actor can be the controlled seat while
  // this client is the authorized submitter. The light follows who may act,
  // resolved against the rendered perspective, so the controller's own plate is
  // never treated as the actor.
  // When the engine published the shared-team owner list, it is the complete
  // authority: it includes the holder while they still owe the decision and
  // excludes every owner who already passed. Only the legacy/collapsed path
  // needs the local-authority fallback below.
  const bindingsAuthoritative = publishedActors.length > 0;
  // CR 723.5: a named seat's decision is someone else's to submit only when the
  // engine published ONE authorized submitter for it. A team window (CR 805.5a)
  // authorizes every teammate, so with several submitters it publishes none and
  // the named seat stays the actor; when one player controls the whole team,
  // every member maps to that controller and the engine publishes it as the
  // unique submitter. The turn-control latch says who controls the turn, not
  // who owes the pending decision, so only the published submitter counts.
  const submissionIsControlled = gameState?.derived?.unique_authorized_submitter != null;
  let actors = semanticActors;
  if (
    !spectating
    && !bindingsAuthoritative
    && canActLocal
    && submissionIsControlled
    && !semanticActors.includes(perspective)
  ) {
    actors = [perspective];
  }
  // The seat is named by the prompt AND this client may submit for it. A named
  // seat without a submission (the controlled player under CR 723.5) is only
  // waited on, so it never reads as the local action cue.
  // The opening-hand prompts publish their own roster of undecided seats, which
  // is the engine's answer for them: no single named seat exists for
  // `canActLocal` to compare against.
  const rosterPrompt = waitingFor?.type === "MulliganDecision"
    || waitingFor?.type === "OpeningHandBottomCards";
  const localIsActor = !spectating && actors.includes(perspective)
    && (canActLocal || rosterPrompt);
  const mine = localIsActor;
  const pending = waitingFor != null && waitingFor.type !== "GameOver"
    && waitingFor.type !== "ResolveAllReady"
    && (actors.length > 0 || waitingFor.type === "PhysicalContest");
  const decision = decisionFor(waitingFor);
  const combat = decision != null && COMBAT_DECISIONS[decision] === true;
  const shared = actors.length > 1;
  // A prompt that requires the bottom seat to answer suspends the auto-pass
  // presentation: the decision itself owns the light. Combat has its own
  // surfaces and stays out of this.
  const forcedLocalDecision = localIsActor && !combat
    && decision != null && decision !== "priority";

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
      // A shared prompt keeps its amber treatment whoever answers it.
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

  return {
    perspective,
    actors,
    act,
    light,
    autoPass: autoKind,
    spectating,
    ...turnDisplay,
    // The underlying wait, not the presentation: an armed auto-pass changes
    // `light` but leaves the seat the table is waiting on.
    prioritySeat: priorityWaitSeat(waitingFor),
    // `useStateDisplay` replaces this with the shared clock's answer.
    priorityPauseLit: true,
    mine,
  };
}

/** The pregame prompts the engine's `pregame_in_progress` names; the turn view is absent while one is open. */
const PREGAME_PROMPTS: ReadonlySet<WaitingFor["type"]> = new Set([
  "CompanionReveal",
  "SecretAgendaChoice",
  "MulliganDecision",
  "OpeningHandBottomCards",
]);

type TurnDisplay = Pick<
  StateDisplay,
  "turn" | "turnTone" | "turnOwner" | "turnSeats" | "turnIsTeammate"
>;

/**
 * Whose turn it is, from the engine's published `derived.turn` (CR 805.4a) and
 * the rendered perspective. A present view whose `owner` is null is a live turn
 * whose active player left (CR 800.4j), so nothing is named. Before the first
 * turn is taken (CR 103.5, CR 103.8) the engine publishes no view; a wire path
 * that predates the field falls back to `active_player`.
 */
function turnDisplayFor(
  gameState: GameState | null,
  waitingFor: WaitingFor | null,
  perspective: PlayerId,
  spectating: boolean,
): TurnDisplay {
  const engineTurn = gameState?.derived?.turn ?? null;
  // A current engine always writes `pass_destination` (an explicit null when
  // withheld), so a derived object that carries it but no `turn` is the engine
  // saying no turn exists yet: beginning-of-game abilities (CR 103.6) publish no
  // view while their prompt is not one of PREGAME_PROMPTS. Only a wire path that
  // predates the field (no `pass_destination`) falls back to `active_player`.
  const engineSpoke = gameState?.derived !== undefined
    && gameState.derived.pass_destination !== undefined;
  const beforeGame = gameState == null || gameState.turn_number === 0
    || (waitingFor != null && PREGAME_PROMPTS.has(waitingFor.type))
    || (engineSpoke && engineTurn === null);
  if (beforeGame) {
    return {
      turn: "beforeGame",
      turnTone: "neutral",
      turnOwner: null,
      turnSeats: [],
      turnIsTeammate: false,
    };
  }
  if (engineTurn !== null && engineTurn.owner === null) {
    return {
      turn: "none",
      turnTone: "neutral",
      turnOwner: null,
      turnSeats: [],
      turnIsTeammate: false,
    };
  }
  const turnOwner = engineTurn?.owner ?? null;
  const turnPlayer = gameState.active_player ?? null;
  const turnSeats = turnOwner
    ? turnOwner.type === "Team" ? turnOwner.data : [turnOwner.data]
    : turnPlayer != null ? [turnPlayer] : [];
  const perspectiveIsTurnSeat = !spectating && turnPlayer === perspective;
  const turnIsTeammate = !spectating && !perspectiveIsTurnSeat
    && turnSeats.includes(perspective);
  const mine = perspectiveIsTurnSeat || turnIsTeammate;
  return {
    turn: mine ? "mine" : "theirs",
    turnTone: mine ? "emerald" : "rose",
    turnOwner,
    turnSeats,
    turnIsTeammate,
  };
}

/**
 * The turn mark one seat's plate carries, or `null` when the seat does not own
 * the turn. CR 805.4a: every seat of a shared turn carries it (both teammates),
 * and a teammate's turn reads emerald like the viewer's own; an opponent's is
 * rose. A spectator has no side, so the bottom seat is emerald and every other
 * seat rose.
 */
export function seatTurnTone(
  display: Pick<StateDisplay, "turn" | "turnSeats" | "spectating" | "perspective">,
  seat: PlayerId,
): "emerald" | "rose" | null {
  if (!display.turnSeats.includes(seat)) return null;
  if (display.spectating) return seat === display.perspective ? "emerald" : "rose";
  return display.turn === "mine" ? "emerald" : "rose";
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
  display: Pick<StateDisplay, "prioritySeat" | "autoPass" | "mine">,
): number | null {
  if (display.prioritySeat === null) return null;
  if (display.autoPass !== "none") return PRIORITY_PAUSE_MS;
  return display.mine ? OWN_PRIORITY_PAUSE_MS : PRIORITY_PAUSE_MS;
}
