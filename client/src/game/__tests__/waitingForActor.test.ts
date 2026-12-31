import { describe, expect, it } from "vitest";

import type { GameState, WaitingFor } from "../../adapter/types";
import { waitingForActorMatches } from "../dispatch";

type DataField<T extends WaitingFor["type"]> = keyof Extract<WaitingFor, { type: T }>["data"];

/**
 * The field of each prompt that names who answers it, as the engine's
 * `WaitingFor::acting_authority()` reads it. A new prompt does not compile until
 * it has a row, and a row can only name a field that prompt has.
 */
const ANSWERED_BY: { [T in WaitingFor["type"]]: DataField<T> | "nobody" } = {
  Priority: "player",
  ResolveAllConsent: "representative",
  ResolveAllReady: "nobody",
  MeldPairChoice: "player",
  MeldAttackTargetChoice: "player",
  EntryAttackTargetChoice: "player",
  EntryBlockingAttackerChoice: "player",
  ActivationCostOneOfChoice: "player",
  MulliganDecision: "pending",
  OpeningHandBottomCards: "pending",
  ManaPayment: "player",
  ManaSourceSelection: "player",
  ChooseXValue: "player",
  PayAmountChoice: "player",
  TargetSelection: "player",
  DeclareAttackers: "player",
  DeclareBlockers: "player",
  GameOver: "nobody",
  ReplacementChoice: "player",
  EntryControllerChoice: "player",
  ReplacementDecisionOrder: "player",
  OrderTriggers: "player",
  CopyTargetChoice: "player",
  ExploreChoice: "player",
  ReturnAsAuraTarget: "player",
  ChooseTokenHost: "player",
  EquipTarget: "player",
  CrewVehicle: "player",
  StationTarget: "player",
  SaddleMount: "player",
  LibraryTopArrangement: "chooser",
  ScryChoice: "player",
  RippleRevealChoice: "player",
  RippleBottomOrder: "player",
  RevealUntilBottomOrder: "player",
  DigBottomOrder: "player",
  ArrangePlanarDeckTopChoice: "player",
  RedistributeLifeTotals: "player",
  CoinFlipKeepChoice: "player",
  DieKeepChoice: "player",
  DigChoice: "player",
  DigRestSplitChoice: "player",
  SurveilChoice: "player",
  RevealChoice: "player",
  SearchChoice: "player",
  SearchPartitionChoice: "player",
  OutsideGameChoice: "player",
  ChooseOneOfBranch: "player",
  TriggerTargetSelection: "player",
  BetweenGamesSideboard: "player",
  BetweenGamesChoosePlayDraw: "player",
  ChooseStartingPlayer: "player",
  ChooseDrawStepOrder: "player",
  NamedChoice: "player",
  OpponentGuess: "player",
  SpellbookDraft: "player",
  DamageSourceChoice: "player",
  ModeChoice: "player",
  AbilityModeChoice: "player",
  DiscardToHandSize: "player",
  OptionalCostChoice: "player",
  CostTypeChoice: "player",
  SpliceOffer: "player",
  DefilerPayment: "player",
  OrderCostReductions: "player",
  CastOffer: "player",
  ModalFaceChoice: "player",
  AlternativeCastChoice: "player",
  MutateMergeChoice: "player",
  CipherEncodeChoice: "player",
  CastingVariantChoice: "player",
  ChoosePermanentTypeSlot: "player",
  MultiTargetSelection: "player",
  MiracleReveal: "player",
  PayCost: "player",
  BlightChoice: "player",
  PayManaAbilityMana: "player",
  ManaAbilityManaPayment: "player",
  ChooseManaColor: "player",
  CollectEvidenceChoice: "player",
  HarmonizeTapChoice: "player",
  OptionalEffectChoice: "player",
  ResolutionOptionalPaymentChoice: "player",
  PairChoice: "player",
  OpponentMayChoice: "player",
  LoopShortcut: "proposer",
  RespondToShortcut: "player",
  PrecastCopyShortcutOffer: "proposer",
  RespondToPrecastCopyShortcut: "player",
  UnlessPayment: "player",
  UnlessPaymentChooseCost: "player",
  WardDiscardChoice: "player",
  WardSacrificeChoice: "player",
  UnlessBounceChoice: "player",
  UnlessBlightChoice: "player",
  ChooseRingBearer: "player",
  RevealUntilKeptChoice: "player",
  RepeatDecision: "player",
  TopOrBottomChoice: "player",
  PopulateChoice: "player",
  SecretAgendaChoice: "player",
  CompanionReveal: "player",
  ChooseLegend: "player",
  CommanderZoneChoice: "player",
  BattleProtectorChoice: "player",
  TributeChoice: "player",
  CombatTaxPayment: "player",
  UntapChoice: "player",
  ChooseUntapSubset: "player",
  ExertChoice: "player",
  EnlistChoice: "player",
  PhyrexianPayment: "player",
  AssignCombatDamage: "player",
  AssignBlockerDamage: "player",
  DistributeAmong: "player",
  MoveCountersDistribution: "player",
  RemoveCountersChoice: "player",
  ChooseFromZoneChoice: "player",
  BeholdChoice: "player",
  EmpowerJaceChoice: "player",
  MemberOrderChoice: "player",
  EffectZoneChoice: "player",
  DrawnThisTurnTopdeckChoice: "player",
  RetargetChoice: "player",
  ProliferateChoice: "player",
  TimeTravelChoice: "player",
  AssistChoosePlayer: "player",
  AssistPayment: "chosen",
  ChooseObjectsSelection: "player",
  ConniveDiscard: "player",
  DiscardChoice: "player",
  HeroEventChoice: "player",
  ManifestDreadChoice: "player",
  LearnChoice: "player",
  ClashChooseOpponent: "player",
  ChooseFromZoneOpponentChooser: "player",
  ChooseAnnouncingOpponent: "player",
  ChooseGiftRecipient: "player",
  ClashCardPlacement: "player",
  PhysicalContest: "nobody",
  AuctionBid: "player",
  VoteChoice: "actor",
  ChooseDungeon: "player",
  ChooseDungeonRoom: "player",
  SpecializeColor: "player",
  ChooseRoomDoor: "player",
  CategoryChoice: "player",
  EachPlayerCopyChosenSelection: "player",
  KeepWithinTotalPowerChoice: "player",
  KeepExactPermanentsChoice: "player",
  CopyRetarget: "player",
  SeparatePilesChooseOpponent: "player",
  SeparatePilesPartition: "player",
  SeparatePilesChoice: "player",
  SectorAssignment: "player",
};

/** The seat that must be found, among seats that must not. */
const ANSWERER = 2;
const SUBJECT = 1;
const CONTROLLER = 3;
const BYSTANDER = 0;

function sample(type: string, field: string): WaitingFor {
  const named: Record<string, unknown> = {
    pending: [{ player: ANSWERER }],
    actor: { type: "Delegated", data: ANSWERER },
  };
  const others = field === "actor" ? { player: SUBJECT } : field === "chosen" ? { caster: SUBJECT } : {};
  const data = field === "nobody" ? {} : { ...others, [field]: named[field] ?? ANSWERER };
  return { type, data } as unknown as WaitingFor;
}

const seated = (priority: number) => ({ priority_player: priority }) as GameState;

describe.each(Object.entries(ANSWERED_BY))("who answers %s", (type, field) => {
  const prompt = sample(type, field as string);
  const state = seated(BYSTANDER);

  it(`is named by ${String(field)}`, () => {
    expect(waitingForActorMatches(prompt, state, ANSWERER)).toBe(field !== "nobody");
    expect(waitingForActorMatches(prompt, state, SUBJECT)).toBe(false);
  });

  // CR 724.5: whoever controls the turn submits, as `priority_player`. The engine does not sync
  // that for Resolve All consent, so this says nothing about it.
  it.runIf(type !== "ResolveAllConsent")("is also the player who controls that turn, for a prompt that asks one player", () => {
    const asksOne = field !== "nobody" && field !== "pending";
    expect(waitingForActorMatches(prompt, seated(CONTROLLER), CONTROLLER)).toBe(asksOne);
  });
});

describe("who answers a vote nobody was delegated", () => {
  it("is its subject", () => {
    const prompt = { type: "VoteChoice", data: { player: SUBJECT, actor: { type: "SubjectActs" } } } as unknown as WaitingFor;
    expect(waitingForActorMatches(prompt, seated(BYSTANDER), SUBJECT)).toBe(true);
    expect(waitingForActorMatches(prompt, seated(BYSTANDER), ANSWERER)).toBe(false);
  });
});
