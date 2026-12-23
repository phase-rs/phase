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
  EntryBlockingAttackerChoice: "targets",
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
  SectorAssignment: "choosePermanents",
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
  AuctionBid: "decide",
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
 * CR 805.5a + CR 724.5: the semantic decision owners the engine published for a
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
   * against this one value, never against the raw local seat: under CR 724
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
   * `"beforeGame"` is no published turn view: the pregame procedure (CR 103.5,
   * CR 103.8), or a payload that carries none. `"none"` is a published view with
   * no owner, a turn whose active player left (CR 800.4j).
   */
  turn: "beforeGame" | "none" | "mine" | "theirs";
  turnTone: "emerald" | "rose" | "neutral";
  /** CR 805.4a: the engine-published turn owner, or `null` when none is published. */
  turnOwner: TurnOwner | null;
  /** Every seat the engine says shares the turn; a singleton when individual. */
  turnSeats: PlayerId[];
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
   * submission to (a controlled player, CR 724.5) is not.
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
  /**
   * The object the engine published a reaction-aware Pass turn as held for
   * (`ViewerInteraction.passTurnResponseTo`), or null/absent. A held request is
   * a live priority window the player decides, so it is not narrated as
   * automation: the engine has already declined to pass this window.
   */
  passTurnResponseTo?: number | null;
  /**
   * The seat this client submits for (`usePlayerId()`), which differs from
   * `perspective` under turn control: the controller renders the controlled
   * seat at the bottom. Used only to recognise a published binding it is the
   * authorized actor for (CR 724.5 + CR 805.5b).
   */
  actingSeat?: PlayerId;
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
  passTurnResponseTo = null,
  actingSeat,
  spectating,
}: StateDisplayInput): StateDisplay {
  // A Pass turn held for a response is an ordinary priority window for the
  // viewer: the light, the pause and the action button all read it as such, so
  // none of them disagrees with the actionable priority row. The engine
  // publishes the reason to the viewer who decides the held window, so it does
  // not matter which request the viewer's OWN seat carries: a controller keeps
  // its own "my next turn" request while it decides a controlled seat's hold.
  const passTurnHeld = !spectating
    && passTurnResponseTo !== null
    && canActLocal
    && waitingFor?.type === "Priority";
  const autoKind = spectating || passTurnHeld ? "none" : autoPassKind(autoPass);
  const turnDisplay = turnDisplayFor(gameState, perspective, spectating);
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
  // CR 724.5: a named seat's decision is someone else's to submit only when the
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
  // seat without a submission (the controlled player under CR 724.5) is only
  // waited on, so it never reads as the local action cue.
  // The opening-hand prompts publish their own roster of undecided seats, which
  // is the engine's answer for them: no single named seat exists for
  // `canActLocal` to compare against.
  const rosterPrompt = waitingFor?.type === "MulliganDecision"
    || waitingFor?.type === "OpeningHandBottomCards";
  // CR 724.5 + CR 805.5b: the controller of a team decides for owners that are
  // not the seat it renders. Once the engine names the authorized actors and
  // this client knows which seat acts for it, those bindings alone decide.
  const bindingDecides = bindingsAuthoritative && actingSeat !== undefined
    && waitingFor?.type === "Priority";
  const localIsActor = !spectating && (
    bindingDecides
      ? (gameState?.derived?.priority_decision_bindings ?? []).some(
        (binding) => binding.authorized_actor === actingSeat,
      )
      : actors.includes(perspective) && (canActLocal || rosterPrompt)
  );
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

type TurnDisplay = Pick<StateDisplay, "turn" | "turnTone" | "turnOwner" | "turnSeats">;

/**
 * Whose turn it is, from the engine's published `derived.turn` (CR 805.4a) and
 * the rendered perspective. With no view, or a view with no owner, no seat is
 * marked: the client never names a turn from `active_player`.
 */
export function turnDisplayFor(
  gameState: GameState | null,
  perspective: PlayerId,
  spectating: boolean,
): TurnDisplay {
  const view = gameState?.derived?.turn;
  const turnOwner = view?.owner ?? null;
  if (turnOwner === null) {
    return { turn: view ? "none" : "beforeGame", turnTone: "neutral", turnOwner, turnSeats: [] };
  }
  const turnSeats = turnOwner.type === "Team" ? turnOwner.data : [turnOwner.data];
  const mine = !spectating && turnSeats.includes(perspective);
  return {
    turn: mine ? "mine" : "theirs",
    turnTone: mine ? "emerald" : "rose",
    turnOwner,
    turnSeats,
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
