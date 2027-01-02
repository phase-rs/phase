import { Factory } from "fishery";

import type {
  CopyTargetSlot,
  DerivedViews,
  FormatConfig,
  GameAction,
  GameObject,
  GameState,
  LegalActionsResult,
  LoopCertificate,
  ManaSourceSelection,
  ManaType,
  ObjectId,
  PendingCast,
  Phase,
  Player,
  PlayerId,
  ReplacementCandidateSummary,
  ShortcutDecisionSchema,
  ShortcutProposal,
  StackEntry,
  TargetSelectionProgress,
  TargetSelectionSlot,
  WaitingFor,
  ViewerInteraction,
} from "../../adapter/types.ts";
import { buildObjectMap } from "./gameObjectFactory.ts";
import type { InteractionId, InteractionChoiceId } from "../../adapter/generated/interaction";

/** The two derived fields a current snapshot publishes for a viewer who may pass. */
export function buildPassOffer(
  destination: NonNullable<DerivedViews["pass_destination"]> = { type: "Step", data: "BeginCombat" },
): Pick<DerivedViews, "pass_destination" | "pass_submission"> {
  return {
    pass_destination: destination,
    pass_submission: {
      interactionId: "priority" as InteractionId,
      response: { type: "choose", data: { choiceId: "pass" as InteractionChoiceId } },
    },
  };
}

export function recommendedPassView(token: string, actor = 0): ViewerInteraction {
  return {
    waitingForKind: { code: "choose", terminal: false, simultaneous: null },
    authorizedSubmitters: [actor], canSubmit: true, autoPassRecommended: true,
    attachmentFans: {}, attachmentViews: {}, availability: { type: "inputRequired" },
    opportunities: [{
      interactionId: "priority" as InteractionId, surfaces: [],
      progress: { selected: 0, minimum: 1, maximum: 1, aggregate: null, confirmable: true },
      response: { type: "exactChoices", data: { choices: [{
        id: token as InteractionChoiceId, status: { type: "available" },
        surfaces: [{ type: "action", data: { code: "passPriority", actionId: null } }],
      }] } },
    }],
  };
}

type PriorityWaitingFor = Extract<WaitingFor, { type: "Priority" }>;
type GameOverWaitingFor = Extract<WaitingFor, { type: "GameOver" }>;
type DeclareAttackersWaitingFor = Extract<WaitingFor, { type: "DeclareAttackers" }>;
type DeclareBlockersWaitingFor = Extract<WaitingFor, { type: "DeclareBlockers" }>;
type ManaPaymentWaitingFor = Extract<WaitingFor, { type: "ManaPayment" }>;
type TargetSelectionWaitingFor = Extract<WaitingFor, { type: "TargetSelection" }>;
type TriggerTargetSelectionWaitingFor = Extract<
  WaitingFor,
  { type: "TriggerTargetSelection" }
>;
type HeroEventChoiceWaitingFor = Extract<WaitingFor, { type: "HeroEventChoice" }>;
type DiscardToHandSizeWaitingFor = Extract<WaitingFor, { type: "DiscardToHandSize" }>;
type DiscardChoiceWaitingFor = Extract<WaitingFor, { type: "DiscardChoice" }>;
type ConniveDiscardWaitingFor = Extract<WaitingFor, { type: "ConniveDiscard" }>;
type WardDiscardChoiceWaitingFor = Extract<WaitingFor, { type: "WardDiscardChoice" }>;
type PayCostWaitingFor = Extract<WaitingFor, { type: "PayCost" }>;
type ChooseXValueWaitingFor = Extract<WaitingFor, { type: "ChooseXValue" }>;
type PayAmountChoiceWaitingFor = Extract<WaitingFor, { type: "PayAmountChoice" }>;
type ManaSourceSelectionWaitingFor = Extract<WaitingFor, { type: "ManaSourceSelection" }>;
type UntapChoiceWaitingFor = Extract<WaitingFor, { type: "UntapChoice" }>;
type ReplacementChoiceWaitingFor = Extract<WaitingFor, { type: "ReplacementChoice" }>;
type AssistPaymentWaitingFor = Extract<WaitingFor, { type: "AssistPayment" }>;
type CastOfferWaitingFor = Extract<WaitingFor, { type: "CastOffer" }>;
type LoopShortcutWaitingFor = Extract<WaitingFor, { type: "LoopShortcut" }>;
type RespondToShortcutWaitingFor = Extract<WaitingFor, { type: "RespondToShortcut" }>;
type CopyRetargetWaitingFor = Extract<WaitingFor, { type: "CopyRetarget" }>;
type CopyTargetChoiceWaitingFor = Extract<WaitingFor, { type: "CopyTargetChoice" }>;
type ExploreChoiceWaitingFor = Extract<WaitingFor, { type: "ExploreChoice" }>;
type PopulateChoiceWaitingFor = Extract<WaitingFor, { type: "PopulateChoice" }>;
type RetargetChoiceWaitingFor = Extract<WaitingFor, { type: "RetargetChoice" }>;
type ReturnAsAuraTargetWaitingFor = Extract<WaitingFor, { type: "ReturnAsAuraTarget" }>;
type ChooseTokenHostWaitingFor = Extract<WaitingFor, { type: "ChooseTokenHost" }>;
type ResolutionOptionalPaymentWaitingFor = Extract<
  WaitingFor,
  { type: "ResolutionOptionalPaymentChoice" }
>;
type OptionalEffectChoiceWaitingFor = Extract<
  WaitingFor,
  { type: "OptionalEffectChoice" }
>;
type ChooseFromZoneChoiceWaitingFor = Extract<WaitingFor, { type: "ChooseFromZoneChoice" }>;
type OpponentMayChoiceWaitingFor = Extract<WaitingFor, { type: "OpponentMayChoice" }>;
type SearchChoiceWaitingFor = Extract<WaitingFor, { type: "SearchChoice" }>;
type EffectZoneChoiceWaitingFor = Extract<WaitingFor, { type: "EffectZoneChoice" }>;
type SeparatePilesPartitionWaitingFor = Extract<WaitingFor, { type: "SeparatePilesPartition" }>;
type AuctionBidWaitingFor = Extract<WaitingFor, { type: "AuctionBid" }>;
type SeparatePilesChoiceWaitingFor = Extract<WaitingFor, { type: "SeparatePilesChoice" }>;
type LearnChoiceWaitingFor = Extract<WaitingFor, { type: "LearnChoice" }>;
type EachPlayerCopyChosenWaitingFor = Extract<WaitingFor, { type: "EachPlayerCopyChosenSelection" }>;
type RemoveCountersWaitingFor = Extract<WaitingFor, { type: "RemoveCountersChoice" }>;
type WaitingForWithData = Extract<WaitingFor, { data: object }>;

/**
 * Shared base for a concrete `WaitingFor` variant factory.
 *
 * `withData` merges top-level payload fields rather than replacing the entire
 * `data` object, so callers retain the variant's valid defaults while changing
 * only the fields relevant to a test.
 */
export abstract class WaitingForFactory<T extends WaitingForWithData> extends Factory<T> {
  withData(data: Partial<T["data"]>) {
    return this.afterBuild((waitingFor) => {
      Object.assign(waitingFor.data, data);
      return waitingFor;
    });
  }
}

abstract class PlayerWaitingForFactory<
  T extends WaitingForWithData & { data: { player: PlayerId } },
> extends WaitingForFactory<T> {
  forPlayer(player: PlayerId) {
    return this.afterBuild((waitingFor) => {
      waitingFor.data.player = player;
      return waitingFor;
    });
  }
}

/**
 * Convenience-method factory for `Player`:
 * `playerFactory.withId(1).withLife(12).withHand(3, 4).build()`.
 */
export class PlayerFactory extends Factory<Player> {
  withId(id: PlayerId) {
    return this.params({ id });
  }

  withLife(life: number) {
    return this.params({ life });
  }

  withHand(...cards: ObjectId[]) {
    return this.params({ hand: cards });
  }

  withLibrary(...cards: ObjectId[]) {
    return this.params({ library: cards });
  }

  withGraveyard(...cards: ObjectId[]) {
    return this.params({ graveyard: cards });
  }
}

// Player ids are 0-based seat numbers, so the sequence is shifted down by one.
export const playerFactory = PlayerFactory.define(({ sequence }): Player => ({
  id: sequence - 1,
  life: 20,
  poison_counters: 0,
  mana_pool: { mana: [] },
  library: [],
  hand: [],
  graveyard: [],
  has_drawn_this_turn: false,
  lands_played_this_turn: 0,
  turns_taken: 0,
}));

export const buildPlayer = (overrides: Partial<Player> = {}): Player => {
  return { ...playerFactory.build(), ...overrides };
};

export const buildPlayers = (
  players: Array<PlayerId | Partial<Player>>,
): Player[] => {
  return players.map((player) =>
    typeof player === "number" ? buildPlayer({ id: player }) : buildPlayer(player),
  );
};

export const formatConfigFactory = Factory.define<FormatConfig>(() => ({
  format: "Standard",
  starting_life: 20,
  min_players: 2,
  max_players: 2,
  deck_size: { type: "Minimum", data: 60 },
  singleton: false,
  command_zone: false,
  commander_damage_threshold: null,
  poison_counter_threshold: 10,
  range_of_influence: null,
  team_based: false,
  sideboard_policy: { type: "Limited", data: 15 },
  default_deck_copy_limit: { type: "UpTo", data: 4 },
  uses_commander: false,
  allow_debug_actions: false,
}));

export const buildFormatConfig = (
  overrides: Partial<FormatConfig> = {},
): FormatConfig => {
  return { ...formatConfigFactory.build(), ...overrides };
};

export const buildCommanderFormatConfig = (
  overrides: Partial<FormatConfig> = {},
): FormatConfig => {
  return buildFormatConfig({
    format: "Commander",
    starting_life: 40,
    min_players: 2,
    max_players: 4,
    deck_size: { type: "Exactly", data: 100 },
    singleton: true,
    command_zone: true,
    commander_damage_threshold: 21,
    uses_commander: true,
    default_deck_copy_limit: { type: "UpTo", data: 1 },
    ...overrides,
  });
};

export class PriorityWaitingForFactory extends PlayerWaitingForFactory<PriorityWaitingFor> {}

export const priorityWaitingForFactory = PriorityWaitingForFactory.define((): PriorityWaitingFor => ({
  type: "Priority",
  data: { player: 0 },
}));

export const buildPriorityWaitingFor = (
  overrides: Partial<PriorityWaitingFor> = {},
): PriorityWaitingFor => {
  return priorityWaitingForFactory.withData(overrides.data ?? {}).build();
};

/** `GameOver` has no prompting player; `winner: null` is a draw. */
export class GameOverWaitingForFactory extends WaitingForFactory<GameOverWaitingFor> {
  withWinner(winner: PlayerId | null) {
    return this.withData({ winner });
  }
}

export const gameOverWaitingForFactory = GameOverWaitingForFactory.define((): GameOverWaitingFor => ({
  type: "GameOver",
  data: { winner: 0 },
}));

export class DeclareAttackersWaitingForFactory extends PlayerWaitingForFactory<DeclareAttackersWaitingFor> {}

export const declareAttackersWaitingForFactory = DeclareAttackersWaitingForFactory.define(
  (): DeclareAttackersWaitingFor => ({
    type: "DeclareAttackers",
    data: { player: 0, valid_attacker_ids: [] },
  }),
);

class DeclareBlockersWaitingForFactory extends PlayerWaitingForFactory<DeclareBlockersWaitingFor> {}

export const declareBlockersWaitingForFactory = DeclareBlockersWaitingForFactory.define(
  (): DeclareBlockersWaitingFor => ({
    type: "DeclareBlockers",
    data: { player: 0, valid_blocker_ids: [], valid_block_targets: {} },
  }),
);

export class ManaPaymentWaitingForFactory extends PlayerWaitingForFactory<ManaPaymentWaitingFor> {}

export const manaPaymentWaitingForFactory = ManaPaymentWaitingForFactory.define((): ManaPaymentWaitingFor => ({
  type: "ManaPayment",
  data: { player: 0 },
}));

export const buildManaPaymentWaitingFor = (
  overrides: Partial<ManaPaymentWaitingFor> = {},
): ManaPaymentWaitingFor => {
  return manaPaymentWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class ResolutionOptionalPaymentWaitingForFactory extends PlayerWaitingForFactory<ResolutionOptionalPaymentWaitingFor> {}

export const resolutionOptionalPaymentWaitingForFactory =
  ResolutionOptionalPaymentWaitingForFactory.define(
    (): ResolutionOptionalPaymentWaitingFor => ({
      type: "ResolutionOptionalPaymentChoice",
      data: {
        player: 0,
        source_id: 1,
        costs: [{ index: 0, cost: { type: "Mana", cost: { type: "Cost", shards: [], generic: 1 } } }],
      },
    }),
  );

export class OptionalEffectChoiceWaitingForFactory extends PlayerWaitingForFactory<OptionalEffectChoiceWaitingFor> {}

export const optionalEffectChoiceWaitingForFactory =
  OptionalEffectChoiceWaitingForFactory.define((): OptionalEffectChoiceWaitingFor => ({
    type: "OptionalEffectChoice",
    data: {
      player: 0,
      source_id: 1,
      description: undefined,
      may_trigger_key: undefined,
      same_card_may_trigger_choice_available: false,
    },
  }));

export class ChooseFromZoneChoiceWaitingForFactory extends PlayerWaitingForFactory<ChooseFromZoneChoiceWaitingFor> {}

export const chooseFromZoneChoiceWaitingForFactory =
  ChooseFromZoneChoiceWaitingForFactory.define((): ChooseFromZoneChoiceWaitingFor => ({
    type: "ChooseFromZoneChoice",
    data: {
      player: 0,
      source_id: 1,
      cards: [],
      count: 0,
      up_to: true,
      constraint: null,
    },
  }));

export class OpponentMayChoiceWaitingForFactory extends PlayerWaitingForFactory<OpponentMayChoiceWaitingFor> {}

export const opponentMayChoiceWaitingForFactory =
  OpponentMayChoiceWaitingForFactory.define((): OpponentMayChoiceWaitingFor => ({
    type: "OpponentMayChoice",
    data: {
      player: 0,
      source_id: 1,
      description: undefined,
      remaining: [],
    },
  }));

export class SearchChoiceWaitingForFactory extends PlayerWaitingForFactory<SearchChoiceWaitingFor> {}

export const searchChoiceWaitingForFactory =
  SearchChoiceWaitingForFactory.define((): SearchChoiceWaitingFor => ({
    type: "SearchChoice",
    data: {
      player: 0,
      cards: [],
      count: 1,
    },
  }));

export class EffectZoneChoiceWaitingForFactory extends PlayerWaitingForFactory<EffectZoneChoiceWaitingFor> {}

/** Defaults to exiling one card from a graveyard, a choice drawn in the card choice overlay. */
export const effectZoneChoiceWaitingForFactory =
  EffectZoneChoiceWaitingForFactory.define((): EffectZoneChoiceWaitingFor => ({
    type: "EffectZoneChoice",
    data: {
      player: 0,
      cards: [],
      count: 1,
      source_id: 1,
      effect_kind: "ChangeZone",
      zone: "Graveyard",
      destination: "Exile",
    },
  }));

export class SeparatePilesPartitionWaitingForFactory extends PlayerWaitingForFactory<SeparatePilesPartitionWaitingFor> {}

/** Defaults to player 1 separating their creatures, with player 0 to choose a pile. */
export const separatePilesPartitionWaitingForFactory =
  SeparatePilesPartitionWaitingForFactory.define((): SeparatePilesPartitionWaitingFor => ({
    type: "SeparatePilesPartition",
    data: {
      player: 1,
      eligible: [],
      remaining_subjects: [],
      completed: [],
      chooser: { kind: "Seat", player: 0 },
      source_id: 1,
    },
  }));

export class AuctionBidWaitingForFactory extends PlayerWaitingForFactory<AuctionBidWaitingFor> {}

export const auctionBidWaitingForFactory =
  AuctionBidWaitingForFactory.define((): AuctionBidWaitingFor => ({
    type: "AuctionBid",
    data: {
      player: 0,
      controller: 0,
      high: null,
      raise: { kind: "Number", min: 0, max: 4294967295 },
      outstanding: [],
      bidders: [0, 1],
      source_id: 1,
    },
  }));

export class SeparatePilesChoiceWaitingForFactory extends PlayerWaitingForFactory<SeparatePilesChoiceWaitingFor> {}

/** Defaults to player 0 choosing one of player 1's two piles. */
export const separatePilesChoiceWaitingForFactory =
  SeparatePilesChoiceWaitingForFactory.define((): SeparatePilesChoiceWaitingFor => ({
    type: "SeparatePilesChoice",
    data: {
      player: 0,
      pending: [],
      current: { subject: 1, pile_a: [], pile_b: [] },
      source_id: 1,
    },
  }));

export class LearnChoiceWaitingForFactory extends PlayerWaitingForFactory<LearnChoiceWaitingFor> {}

export const learnChoiceWaitingForFactory =
  LearnChoiceWaitingForFactory.define((): LearnChoiceWaitingFor => ({
    type: "LearnChoice",
    data: {
      player: 0,
      hand_cards: [],
    },
  }));

export class UntapChoiceWaitingForFactory extends PlayerWaitingForFactory<UntapChoiceWaitingFor> {}

export const untapChoiceWaitingForFactory =
  UntapChoiceWaitingForFactory.define((): UntapChoiceWaitingFor => ({
    type: "UntapChoice",
    data: { player: 0, candidates: [1] },
  }));

export const buildUntapChoiceWaitingFor = (
  overrides: Partial<UntapChoiceWaitingFor> = {},
): UntapChoiceWaitingFor => {
  return untapChoiceWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class ReplacementChoiceWaitingForFactory extends PlayerWaitingForFactory<ReplacementChoiceWaitingFor> {
  /** Sets the candidates together with the `candidate_count` the engine sends beside them. */
  withCandidates(candidates: ReplacementCandidateSummary[]) {
    return this.withData({ candidates, candidate_count: candidates.length });
  }
}

export const replacementChoiceWaitingForFactory =
  ReplacementChoiceWaitingForFactory.define((): ReplacementChoiceWaitingFor => ({
    type: "ReplacementChoice",
    data: {
      player: 0,
      candidate_count: 2,
      candidates: [
        { source_id: 1, source_name: "First source", description: "First effect" },
        { source_id: 2, source_name: "Second source", description: "Second effect" },
      ],
      kind: { type: "Order" },
    },
  }));

export const pendingCastFactory = Factory.define<PendingCast>(() => ({
  object_id: 1,
  card_id: 1,
  ability: { targets: [] },
  cost: { type: "NoCost" },
}));

export const buildPendingCast = (
  overrides: Partial<PendingCast> = {},
): PendingCast => {
  return { ...pendingCastFactory.build(), ...overrides };
};

export const targetSelectionSlotFactory = Factory.define<TargetSelectionSlot>(() => ({
  legal_targets: [],
  optional: false,
}));

export const buildTargetSelectionSlot = (
  overrides: Partial<TargetSelectionSlot> = {},
): TargetSelectionSlot => {
  return { ...targetSelectionSlotFactory.build(), ...overrides };
};

export const copyTargetSlotFactory = Factory.define<CopyTargetSlot>(() => ({
  legal_alternatives: [],
}));

export const buildCopyTargetSlot = (
  overrides: Partial<CopyTargetSlot> = {},
): CopyTargetSlot => {
  return { ...copyTargetSlotFactory.build(), ...overrides };
};

export const targetSelectionProgressFactory =
  Factory.define<TargetSelectionProgress>(() => ({
    current_slot: 0,
    current_legal_targets: [],
  }));

export const buildTargetSelectionProgress = (
  overrides: Partial<TargetSelectionProgress> = {},
): TargetSelectionProgress => {
  return { ...targetSelectionProgressFactory.build(), ...overrides };
};

export class TargetSelectionWaitingForFactory extends PlayerWaitingForFactory<TargetSelectionWaitingFor> {}

export const targetSelectionWaitingForFactory =
  TargetSelectionWaitingForFactory.define((): TargetSelectionWaitingFor => ({
    type: "TargetSelection",
    data: {
      player: 0,
      pending_cast: buildPendingCast(),
      target_slots: [buildTargetSelectionSlot()],
      selection: buildTargetSelectionProgress(),
    },
  }));

export const buildTargetSelectionWaitingFor = (
  overrides: Partial<TargetSelectionWaitingFor> = {},
): TargetSelectionWaitingFor => {
  return targetSelectionWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class HeroEventChoiceWaitingForFactory extends PlayerWaitingForFactory<HeroEventChoiceWaitingFor> {}

export const heroEventChoiceWaitingForFactory =
  HeroEventChoiceWaitingForFactory.define((): HeroEventChoiceWaitingFor => ({
    type: "HeroEventChoice",
    data: {
      player: 0,
      event: { type: "ChromeOverload" },
      event_id: 1,
      cards: [],
      count: 1,
      copies_pending: 0,
    },
  }));

export const buildHeroEventChoiceWaitingFor = (
  overrides: Partial<HeroEventChoiceWaitingFor> = {},
): HeroEventChoiceWaitingFor => {
  return heroEventChoiceWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class DiscardToHandSizeWaitingForFactory extends PlayerWaitingForFactory<DiscardToHandSizeWaitingFor> {}

export const discardToHandSizeWaitingForFactory =
  DiscardToHandSizeWaitingForFactory.define((): DiscardToHandSizeWaitingFor => ({
    type: "DiscardToHandSize",
    data: {
      player: 0,
      count: 1,
      cards: [],
    },
  }));

export class DiscardChoiceWaitingForFactory extends PlayerWaitingForFactory<DiscardChoiceWaitingFor> {}

export const discardChoiceWaitingForFactory =
  DiscardChoiceWaitingForFactory.define((): DiscardChoiceWaitingFor => ({
    type: "DiscardChoice",
    data: {
      player: 0,
      count: 1,
      cards: [],
      source_id: 1,
      effect_kind: "Discard",
    },
  }));

export class RemoveCountersWaitingForFactory extends PlayerWaitingForFactory<RemoveCountersWaitingFor> {}

export const removeCountersWaitingForFactory =
  RemoveCountersWaitingForFactory.define((): RemoveCountersWaitingFor => ({
    type: "RemoveCountersChoice",
    data: { player: 0, available: [], pending_effect: {} },
  }));

export class ConniveDiscardWaitingForFactory extends PlayerWaitingForFactory<ConniveDiscardWaitingFor> {}

export const conniveDiscardWaitingForFactory =
  ConniveDiscardWaitingForFactory.define((): ConniveDiscardWaitingFor => ({
    type: "ConniveDiscard",
    data: {
      player: 0,
      conniver_id: 1,
      source_id: 1,
      cards: [],
      count: 1,
    },
  }));

export class WardDiscardChoiceWaitingForFactory extends PlayerWaitingForFactory<WardDiscardChoiceWaitingFor> {}

export const wardDiscardChoiceWaitingForFactory =
  WardDiscardChoiceWaitingForFactory.define((): WardDiscardChoiceWaitingFor => ({
    type: "WardDiscardChoice",
    data: {
      player: 0,
      cards: [],
      pending_effect: {},
      remaining: 1,
    },
  }));

export class PayCostWaitingForFactory extends PlayerWaitingForFactory<PayCostWaitingFor> {}

/** Defaults to a spell's discard cost, the cancellable cost prompt. */
export const payCostWaitingForFactory =
  PayCostWaitingForFactory.define((): PayCostWaitingFor => ({
    type: "PayCost",
    data: {
      player: 0,
      kind: { type: "Discard" },
      choices: [],
      count: 1,
      min_count: 1,
      resume: { type: "Spell", Spell: buildPendingCast() },
    },
  }));

export class TriggerTargetSelectionWaitingForFactory extends PlayerWaitingForFactory<TriggerTargetSelectionWaitingFor> {}

export const triggerTargetSelectionWaitingForFactory =
  TriggerTargetSelectionWaitingForFactory.define((): TriggerTargetSelectionWaitingFor => ({
    type: "TriggerTargetSelection",
    data: {
      player: 0,
      target_slots: [buildTargetSelectionSlot()],
      selection: buildTargetSelectionProgress(),
    },
  }));

export const buildTriggerTargetSelectionWaitingFor = (
  overrides: Partial<TriggerTargetSelectionWaitingFor> = {},
): TriggerTargetSelectionWaitingFor => {
  return triggerTargetSelectionWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class CopyRetargetWaitingForFactory extends PlayerWaitingForFactory<CopyRetargetWaitingFor> {}

export const copyRetargetWaitingForFactory =
  CopyRetargetWaitingForFactory.define((): CopyRetargetWaitingFor => ({
    type: "CopyRetarget",
    data: {
      player: 0,
      copy_id: 1,
      current_slot: 0,
      target_slots: [buildCopyTargetSlot()],
    },
  }));

export const buildCopyRetargetWaitingFor = (
  overrides: Partial<CopyRetargetWaitingFor> = {},
): CopyRetargetWaitingFor => {
  return copyRetargetWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class CopyTargetChoiceWaitingForFactory
  extends PlayerWaitingForFactory<CopyTargetChoiceWaitingFor> {}

export const copyTargetChoiceWaitingForFactory =
  CopyTargetChoiceWaitingForFactory.define((): CopyTargetChoiceWaitingFor => ({
    type: "CopyTargetChoice",
    data: { player: 0, source_id: 1, valid_targets: [] },
  }));

export const buildCopyTargetChoiceWaitingFor = (
  overrides: Partial<CopyTargetChoiceWaitingFor> = {},
): CopyTargetChoiceWaitingFor => {
  return copyTargetChoiceWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class ExploreChoiceWaitingForFactory extends PlayerWaitingForFactory<ExploreChoiceWaitingFor> {}

export const exploreChoiceWaitingForFactory =
  ExploreChoiceWaitingForFactory.define((): ExploreChoiceWaitingFor => ({
    type: "ExploreChoice",
    data: { player: 0, source_id: 1, choosable: [], remaining: [], pending_effect: {} },
  }));

export const buildExploreChoiceWaitingFor = (
  overrides: Partial<ExploreChoiceWaitingFor> = {},
): ExploreChoiceWaitingFor => {
  return exploreChoiceWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class PopulateChoiceWaitingForFactory extends PlayerWaitingForFactory<PopulateChoiceWaitingFor> {}

export const populateChoiceWaitingForFactory =
  PopulateChoiceWaitingForFactory.define((): PopulateChoiceWaitingFor => ({
    type: "PopulateChoice",
    data: { player: 0, source_id: 1, valid_tokens: [] },
  }));

export const buildPopulateChoiceWaitingFor = (
  overrides: Partial<PopulateChoiceWaitingFor> = {},
): PopulateChoiceWaitingFor => {
  return populateChoiceWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class RetargetChoiceWaitingForFactory extends PlayerWaitingForFactory<RetargetChoiceWaitingFor> {}

export const retargetChoiceWaitingForFactory =
  RetargetChoiceWaitingForFactory.define((): RetargetChoiceWaitingFor => ({
    type: "RetargetChoice",
    data: {
      player: 0,
      stack_entry_index: 0,
      scope: { type: "Single" },
      current_targets: [],
      slots: [],
      slot_pools: [],
      legal_new_targets: [],
    },
  }));

export const buildRetargetChoiceWaitingFor = (
  overrides: Partial<RetargetChoiceWaitingFor> = {},
): RetargetChoiceWaitingFor => {
  return retargetChoiceWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class ReturnAsAuraTargetWaitingForFactory
  extends PlayerWaitingForFactory<ReturnAsAuraTargetWaitingFor> {}

export const returnAsAuraTargetWaitingForFactory =
  ReturnAsAuraTargetWaitingForFactory.define((): ReturnAsAuraTargetWaitingFor => ({
    type: "ReturnAsAuraTarget",
    data: {
      player: 0,
      source_id: 1,
      returned_id: 2,
      legal_targets: [],
      pending_effect: null,
    },
  }));

export const buildReturnAsAuraTargetWaitingFor = (
  overrides: Partial<ReturnAsAuraTargetWaitingFor> = {},
): ReturnAsAuraTargetWaitingFor => {
  return returnAsAuraTargetWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class ChooseTokenHostWaitingForFactory
  extends PlayerWaitingForFactory<ChooseTokenHostWaitingFor> {}

export const chooseTokenHostWaitingForFactory =
  ChooseTokenHostWaitingForFactory.define((): ChooseTokenHostWaitingFor => ({
    type: "ChooseTokenHost",
    data: {
      player: 0,
      source_id: 1,
      legal_targets: [],
      pending_ability: null,
    },
  }));

export const buildChooseTokenHostWaitingFor = (
  overrides: Partial<ChooseTokenHostWaitingFor> = {},
): ChooseTokenHostWaitingFor => {
  return chooseTokenHostWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class ChooseXValueWaitingForFactory extends PlayerWaitingForFactory<ChooseXValueWaitingFor> {}

export const chooseXValueWaitingForFactory =
  ChooseXValueWaitingForFactory.define((): ChooseXValueWaitingFor => ({
    type: "ChooseXValue",
    data: {
      player: 0,
      max: 0,
      pending_cast: buildPendingCast(),
    },
  }));

export const buildChooseXValueWaitingFor = (
  overrides: Partial<ChooseXValueWaitingFor> = {},
): ChooseXValueWaitingFor => {
  return chooseXValueWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class PayAmountChoiceWaitingForFactory extends PlayerWaitingForFactory<PayAmountChoiceWaitingFor> {}

export const payAmountChoiceWaitingForFactory =
  PayAmountChoiceWaitingForFactory.define((): PayAmountChoiceWaitingFor => ({
    type: "PayAmountChoice",
    data: {
      player: 0,
      resource: { type: "Energy" },
      min: 0,
      max: 0,
      source_id: 0,
    },
  }));

export const buildPayAmountChoiceWaitingFor = (
  overrides: Partial<PayAmountChoiceWaitingFor> = {},
): PayAmountChoiceWaitingFor => {
  return payAmountChoiceWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class ManaSourceOptionFactory extends Factory<ManaSourceSelection> {
  forSource(objectId: ObjectId, incarnation = 0) {
    return this.params({ source: { object_id: objectId, incarnation } });
  }

  abilityIndex(n: number) {
    return this.params({ ability_index: n });
  }

  concrete(manaType: ManaType) {
    return this.afterBuild((selection) => {
      selection.mana_type = manaType;
      selection.output = { type: "Concrete", data: manaType };
      return selection;
    });
  }

  deferred(quantity: number | "Variable" = 1) {
    return this.afterBuild((selection) => {
      selection.mana_type = "Colorless";
      selection.output = {
        type: "DeferredColorChoice",
        data: { quantity: quantity === "Variable" ? { type: "Variable" } : { type: "Fixed", data: quantity } },
      };
      selection.atomic_combination = null;
      return selection;
    });
  }

  withCombination(types: ManaType[]) {
    return this.afterBuild((selection) => {
      selection.atomic_combination = types;
      return selection;
    });
  }

}

export const manaSourceOptionFactory = ManaSourceOptionFactory.define(
  (): ManaSourceSelection => ({
    source: { object_id: 1, incarnation: 0 },
    ability_index: 0,
    mana_type: "Black",
    output: { type: "Concrete", data: "Black" },
    atomic_combination: null,
    restrictions: [],
    penalty: "Sacrifices",
    taps_for_mana: [],
  }),
);

export class ManaSourceSelectionWaitingForFactory extends PlayerWaitingForFactory<ManaSourceSelectionWaitingFor> {}

export const manaSourceSelectionWaitingForFactory =
  ManaSourceSelectionWaitingForFactory.define((): ManaSourceSelectionWaitingFor => ({
    type: "ManaSourceSelection",
    data: { player: 0, options: [] },
  }));

export const buildManaSourceSelectionWaitingFor = (
  overrides: Partial<ManaSourceSelectionWaitingFor> = {},
): ManaSourceSelectionWaitingFor => {
  return manaSourceSelectionWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class AssistPaymentWaitingForFactory extends WaitingForFactory<AssistPaymentWaitingFor> {
  withCaster(caster: PlayerId) {
    return this.withData({ caster });
  }

  withChosen(chosen: PlayerId) {
    return this.withData({ chosen });
  }
}

export const assistPaymentWaitingForFactory =
  AssistPaymentWaitingForFactory.define((): AssistPaymentWaitingFor => ({
    type: "AssistPayment",
    data: {
      caster: 1,
      chosen: 0,
      max_generic: 0,
    },
  }));

export const buildAssistPaymentWaitingFor = (
  overrides: Partial<AssistPaymentWaitingFor> = {},
): AssistPaymentWaitingFor => {
  return assistPaymentWaitingForFactory.withData(overrides.data ?? {}).build();
};

export class CastOfferWaitingForFactory extends PlayerWaitingForFactory<CastOfferWaitingFor> {
  withKind(kind: CastOfferWaitingFor["data"]["kind"]) {
    return this.withData({ kind });
  }

  adventure(objectId: ObjectId, cardId: ObjectId = objectId) {
    return this.withKind({
      type: "Adventure",
      object_id: objectId,
      card_id: cardId,
      payment_mode: { type: "Auto" },
    });
  }
}

export const castOfferWaitingForFactory = CastOfferWaitingForFactory.define((): CastOfferWaitingFor => ({
  type: "CastOffer",
  data: {
    player: 0,
    kind: {
      type: "Adventure",
      object_id: 1,
      card_id: 1,
      payment_mode: { type: "Auto" },
    },
  },
}));

export const buildCastOfferWaitingFor = ({
  player,
  kind,
}: {
  player?: PlayerId;
  kind?: CastOfferWaitingFor["data"]["kind"];
} = {}): CastOfferWaitingFor => {
  let factory = castOfferWaitingForFactory;
  if (player !== undefined) factory = factory.forPlayer(player);
  if (kind !== undefined) factory = factory.withKind(kind);
  return factory.build();
};

interface WaitingForTransient {
  variant?: WaitingFor;
}

class EachPlayerCopyChosenWaitingForFactory extends PlayerWaitingForFactory<EachPlayerCopyChosenWaitingFor> {}

const eachPlayerCopyChosenWaitingForFactory = EachPlayerCopyChosenWaitingForFactory.define(
  (): EachPlayerCopyChosenWaitingFor => ({
    type: "EachPlayerCopyChosenSelection",
    data: {
      player: 0,
      eligible: [],
      min: 1,
      max: 1,
      choose_filter: {},
      choose_scope: { type: "Any" },
      source_id: 1,
      source_controller: 0,
      remaining_players: [],
      all_choices: [],
      scoped_players: [0],
    },
  }),
);

/**
 * Convenience-method factory over the `WaitingFor` union — one method per
 * variant, defaults sourced from the per-variant factories above:
 *
 *   waitingForFactory.targetSelection({ player: 1 }).build()
 *
 * The variant is carried as a transient param (not `params`) so switching
 * variants never deep-merges one variant's `data` keys into another's.
 * Use one variant method per chain.
 */
export class WaitingForVariantFactory extends Factory<WaitingFor, WaitingForTransient> {
  priority(player: PlayerId = 0) {
    return this.variant(priorityWaitingForFactory.forPlayer(player).build());
  }

  gameOver(winner: PlayerId | null = 0) {
    return this.variant(gameOverWaitingForFactory.withWinner(winner).build());
  }

  manaPayment(player: PlayerId = 0) {
    return this.variant(manaPaymentWaitingForFactory.forPlayer(player).build());
  }

  declareAttackers(data: Partial<DeclareAttackersWaitingFor["data"]> = {}) {
    return this.variant(declareAttackersWaitingForFactory.withData(data).build());
  }

  declareBlockers(data: Partial<DeclareBlockersWaitingFor["data"]> = {}) {
    return this.variant(declareBlockersWaitingForFactory.withData(data).build());
  }

  resolutionOptionalPayment(
    data: Partial<ResolutionOptionalPaymentWaitingFor["data"]> = {},
  ) {
    return this.variant(
      resolutionOptionalPaymentWaitingForFactory.withData(data).build(),
    );
  }

  optionalEffectChoice(data: Partial<OptionalEffectChoiceWaitingFor["data"]> = {}) {
    return this.variant(optionalEffectChoiceWaitingForFactory.withData(data).build());
  }

  chooseFromZoneChoice(data: Partial<ChooseFromZoneChoiceWaitingFor["data"]> = {}) {
    return this.variant(chooseFromZoneChoiceWaitingForFactory.withData(data).build());
  }

  searchChoice(data: Partial<SearchChoiceWaitingFor["data"]> = {}) {
    return this.variant(searchChoiceWaitingForFactory.withData(data).build());
  }

  effectZoneChoice(data: Partial<EffectZoneChoiceWaitingFor["data"]> = {}) {
    return this.variant(effectZoneChoiceWaitingForFactory.withData(data).build());
  }

  separatePilesPartition(data: Partial<SeparatePilesPartitionWaitingFor["data"]> = {}) {
    return this.variant(separatePilesPartitionWaitingForFactory.withData(data).build());
  }

  auctionBid(data: Partial<AuctionBidWaitingFor["data"]> = {}) {
    return this.variant(auctionBidWaitingForFactory.withData(data).build());
  }

  separatePilesChoice(data: Partial<SeparatePilesChoiceWaitingFor["data"]> = {}) {
    return this.variant(separatePilesChoiceWaitingForFactory.withData(data).build());
  }

  learnChoice(data: Partial<LearnChoiceWaitingFor["data"]> = {}) {
    return this.variant(learnChoiceWaitingForFactory.withData(data).build());
  }

  eachPlayerCopyChosen(data: Partial<EachPlayerCopyChosenWaitingFor["data"]> = {}) {
    return this.variant(eachPlayerCopyChosenWaitingForFactory.withData(data).build());
  }

  opponentMayChoice(data: Partial<OpponentMayChoiceWaitingFor["data"]> = {}) {
    return this.variant(opponentMayChoiceWaitingForFactory.withData(data).build());
  }

  untapChoice(data: Partial<UntapChoiceWaitingFor["data"]> = {}) {
    return this.variant(untapChoiceWaitingForFactory.withData(data).build());
  }

  replacementChoice(data: Partial<ReplacementChoiceWaitingFor["data"]> = {}) {
    // `candidate_count` follows the candidates unless `data` sets it as well.
    const prompt = data.candidates
      ? replacementChoiceWaitingForFactory.withCandidates(data.candidates)
      : replacementChoiceWaitingForFactory;
    return this.variant(prompt.withData(data).build());
  }

  targetSelection(data: Partial<TargetSelectionWaitingFor["data"]> = {}) {
    return this.variant(targetSelectionWaitingForFactory.withData(data).build());
  }

  heroEventChoice(data: Partial<HeroEventChoiceWaitingFor["data"]> = {}) {
    return this.variant(heroEventChoiceWaitingForFactory.withData(data).build());
  }

  discardToHandSize(data: Partial<DiscardToHandSizeWaitingFor["data"]> = {}) {
    return this.variant(discardToHandSizeWaitingForFactory.withData(data).build());
  }

  discardChoice(data: Partial<DiscardChoiceWaitingFor["data"]> = {}) {
    return this.variant(discardChoiceWaitingForFactory.withData(data).build());
  }

  removeCounters(data: Partial<RemoveCountersWaitingFor["data"]> = {}) {
    return this.variant(removeCountersWaitingForFactory.withData(data).build());
  }

  conniveDiscard(data: Partial<ConniveDiscardWaitingFor["data"]> = {}) {
    return this.variant(conniveDiscardWaitingForFactory.withData(data).build());
  }

  wardDiscardChoice(data: Partial<WardDiscardChoiceWaitingFor["data"]> = {}) {
    return this.variant(wardDiscardChoiceWaitingForFactory.withData(data).build());
  }

  payCost(data: Partial<PayCostWaitingFor["data"]> = {}) {
    return this.variant(payCostWaitingForFactory.withData(data).build());
  }

  triggerTargetSelection(
    data: Partial<TriggerTargetSelectionWaitingFor["data"]> = {},
  ) {
    return this.variant(triggerTargetSelectionWaitingForFactory.withData(data).build());
  }

  copyTargetChoice(data: Partial<CopyTargetChoiceWaitingFor["data"]> = {}) {
    return this.variant(copyTargetChoiceWaitingForFactory.withData(data).build());
  }

  exploreChoice(data: Partial<ExploreChoiceWaitingFor["data"]> = {}) {
    return this.variant(exploreChoiceWaitingForFactory.withData(data).build());
  }

  populateChoice(data: Partial<PopulateChoiceWaitingFor["data"]> = {}) {
    return this.variant(populateChoiceWaitingForFactory.withData(data).build());
  }

  chooseXValue(data: Partial<ChooseXValueWaitingFor["data"]> = {}) {
    return this.variant(chooseXValueWaitingForFactory.withData(data).build());
  }

  payAmountChoice(data: Partial<PayAmountChoiceWaitingFor["data"]> = {}) {
    return this.variant(payAmountChoiceWaitingForFactory.withData(data).build());
  }

  manaSourceSelection(data: Partial<ManaSourceSelectionWaitingFor["data"]> = {}) {
    return this.variant(manaSourceSelectionWaitingForFactory.withData(data).build());
  }

  assistPayment(data: Partial<AssistPaymentWaitingFor["data"]> = {}) {
    return this.variant(assistPaymentWaitingForFactory.withData(data).build());
  }

  castOffer({
    player,
    kind,
  }: {
    player?: PlayerId;
    kind?: CastOfferWaitingFor["data"]["kind"];
  } = {}) {
    let factory = castOfferWaitingForFactory;
    if (player !== undefined) factory = factory.forPlayer(player);
    if (kind !== undefined) factory = factory.withKind(kind);
    return this.variant(factory.build());
  }

  private variant(variant: WaitingFor) {
    return this.transient({ variant });
  }
}

export const waitingForFactory = WaitingForVariantFactory.define(
  ({ transientParams }) => transientParams.variant ?? buildPriorityWaitingFor(),
);

export class LoopShortcutWaitingForFactory extends WaitingForFactory<LoopShortcutWaitingFor> {
  withProposer(proposer: PlayerId) {
    return this.withData({ proposer });
  }

  withPredictedWinner(predictedWinner: PlayerId | null) {
    return this.withData({ predicted_winner: predictedWinner });
  }

  withCertificate(certificate: Partial<LoopCertificate>) {
    return this.afterBuild((waitingFor) => {
      waitingFor.data.certificate = { ...waitingFor.data.certificate, ...certificate };
      return waitingFor;
    });
  }

  withSchema(schema: Partial<ShortcutDecisionSchema>) {
    return this.afterBuild((waitingFor) => {
      const mergedSchema = { ...waitingFor.data.schema, ...schema };
      mergedSchema.convoke_tappable_count = mergedSchema.points.reduce(
        (total, point) =>
          typeof point.kind === "object" && "ConvokeTaps" in point.kind
            ? total + point.kind.ConvokeTaps.tappable.length
            : total,
        0,
      );
      waitingFor.data.schema = mergedSchema;
      return waitingFor;
    });
  }
}

export const loopShortcutWaitingForFactory = LoopShortcutWaitingForFactory.define((): LoopShortcutWaitingFor => ({
  type: "LoopShortcut",
  data: {
    proposer: 0,
    predicted_winner: 0,
    certificate: {
      unbounded: [{ DamageDealt: 1 }],
      win_kind: "LethalDamage",
      mandatory: false,
      residual_board_delta: { added: [], removed: [] },
    },
    schema: {
      iteration_count: "WithoutEnd",
      points: [],
      convoke_tappable_count: 0,
    },
  },
}));

export const buildLoopShortcutWaitingFor = ({
  proposer,
  predictedWinner,
  certificate,
  schema,
}: {
  proposer?: PlayerId;
  predictedWinner?: PlayerId | null;
  certificate?: Partial<LoopCertificate>;
  schema?: Partial<ShortcutDecisionSchema>;
} = {}): LoopShortcutWaitingFor => {
  let factory = loopShortcutWaitingForFactory;
  if (proposer !== undefined) factory = factory.withProposer(proposer);
  if (predictedWinner !== undefined) factory = factory.withPredictedWinner(predictedWinner);
  if (certificate !== undefined) factory = factory.withCertificate(certificate);
  if (schema !== undefined) factory = factory.withSchema(schema);
  return factory.build();
};

export class RespondToShortcutWaitingForFactory extends PlayerWaitingForFactory<RespondToShortcutWaitingFor> {
  withProposal(proposal: Partial<ShortcutProposal>) {
    return this.afterBuild((waitingFor) => {
      waitingFor.data.proposal = { ...waitingFor.data.proposal, ...proposal };
      return waitingFor;
    });
  }
}

export const respondToShortcutWaitingForFactory =
  RespondToShortcutWaitingForFactory.define((): RespondToShortcutWaitingFor => ({
    type: "RespondToShortcut",
    data: {
      player: 0,
      proposal: {
        proposer: 1,
        predicted_winner: 1,
        count: "WithoutEnd",
        unbounded: [{ DamageDealt: 1 }],
        win_kind: "LethalDamage",
      },
    },
  }));

export const buildRespondToShortcutWaitingFor = ({
  player,
  proposal,
}: {
  player?: PlayerId;
  proposal?: Partial<ShortcutProposal>;
} = {}): RespondToShortcutWaitingFor => {
  let factory = respondToShortcutWaitingForFactory;
  if (player !== undefined) factory = factory.forPlayer(player);
  if (proposal !== undefined) factory = factory.withProposal(proposal);
  return factory.build();
};

export const stackEntryFactory = Factory.define<StackEntry>(({ sequence }) => ({
  id: sequence,
  source_id: 1,
  controller: 0,
  kind: {
    type: "Spell",
    data: {
      card_id: 1,
      ability: { targets: [] },
    },
  },
}));

export const buildStackEntry = (
  overrides: Partial<StackEntry> = {},
): StackEntry => {
  return { ...stackEntryFactory.build(), ...overrides };
};

export const legalActionsResultFactory = Factory.define<LegalActionsResult>(() => ({
  actions: [],
  autoPassRecommended: false,
  endContinuousEffectOffers: [],
}));

export const buildLegalActionsResult = (
  overrides: Partial<LegalActionsResult> = {},
): LegalActionsResult => {
  return { ...legalActionsResultFactory.build(), ...overrides };
};

export const buildGameActions = (...actions: GameAction[]): GameAction[] => actions;

/**
 * Convenience-method factory for `GameState`. Methods chain and compose:
 *
 *   gameStateFactory
 *     .withPlayers(0, 1)
 *     .withObjects(bolt, bear)      // derives objects map, battlefield, next_object_id
 *     .targetSelection({ player: 0 })
 *     .build()
 *
 * Prefer chaining these over passing raw override objects to `.build()`.
 */
export class GameStateFactory extends Factory<GameState> {
  // --- Turn structure ---
  activePlayer(player: PlayerId) {
    return this.params({ active_player: player, priority_player: player });
  }

  inPhase(phase: Phase) {
    return this.params({ phase });
  }

  onTurn(turn: number) {
    return this.params({ turn_number: turn });
  }

  // --- Players / objects / stack ---
  withPlayers(...players: Array<PlayerId | Partial<Player>>) {
    const built = buildPlayers(players);
    return this.params({ players: built, seat_order: built.map((p) => p.id) });
  }

  /** Sets `objects` and derives `battlefield` and `next_object_id` from them. */
  withObjects(...objects: GameObject[]) {
    return this.params({
      objects: buildObjectMap(...objects),
      battlefield: objects.filter((o) => o.zone === "Battlefield").map((o) => o.id),
      next_object_id: objects.length
        ? Math.max(...objects.map((o) => o.id)) + 1
        : 1,
    });
  }

  withCommandZone(...ids: ObjectId[]) {
    return this.params({ command_zone: ids });
  }

  /** Replace both sides of a host's attachment list, including moves between hosts. */
  withAttachments(host: ObjectId, ...ids: ObjectId[]) {
    return this.afterBuild((state) => {
      const objects = state.objects;
      const next = new Set(ids);
      for (const id of objects[host].attachments) {
        if (!next.has(id)) objects[id] = { ...objects[id], attached_to: null };
      }
      for (const id of next) {
        const previous = objects[id].attached_to;
        if (previous?.type === "Object" && previous.data !== host) {
          const oldHost = objects[previous.data];
          objects[previous.data] = { ...oldHost, attachments: oldHost.attachments.filter((other) => other !== id) };
        }
        objects[id] = { ...objects[id], attached_to: { type: "Object", data: host } };
      }
      objects[host] = { ...objects[host], attachments: [...next] };
    });
  }

  /** Put the supplied exile objects in the shared zone and publish their source links. */
  withTrackedExiles(source: ObjectId, ...ids: ObjectId[]) {
    return this.afterBuild((state) => {
      state.exile.push(...ids);
      state.exile_links = [...(state.exile_links ?? []),
        ...ids.map((exiled_id) => ({ exiled_id, source_id: source, kind: "TrackedBySource" as const }))];
      const linked = state.derived?.linked_exile_ids;
      state.derived = { ...state.derived, linked_exile_ids: { ...linked, [source]: [...(linked?.[source] ?? []), ...ids] } };
    });
  }

  withActivationPreviewText(text: NonNullable<DerivedViews["activation_preview_text"]>) {
    return this.params({ derived: { activation_preview_text: text } });
  }

  withStack(...entries: StackEntry[]) {
    return this.params({ stack: entries });
  }

  commander() {
    return this.params({ format_config: buildCommanderFormatConfig() });
  }

  // --- WaitingFor variants (each replaces `waiting_for` exactly) ---
  priority(player: PlayerId = 0) {
    return this.waitingFor(waitingForFactory.priority(player).build());
  }

  gameOver(winner: PlayerId | null = 0) {
    return this.waitingFor(waitingForFactory.gameOver(winner).build());
  }

  manaPayment(player: PlayerId = 0) {
    return this.waitingFor(waitingForFactory.manaPayment(player).build());
  }

  declareAttackers(data: Partial<DeclareAttackersWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.declareAttackers(data).build());
  }

  declareBlockers(data: Partial<DeclareBlockersWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.declareBlockers(data).build());
  }

  resolutionOptionalPayment(
    data: Partial<ResolutionOptionalPaymentWaitingFor["data"]> = {},
  ) {
    return this.waitingFor(waitingForFactory.resolutionOptionalPayment(data).build());
  }

  optionalEffectChoice(data: Partial<OptionalEffectChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.optionalEffectChoice(data).build());
  }

  chooseFromZoneChoice(data: Partial<ChooseFromZoneChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.chooseFromZoneChoice(data).build());
  }

  searchChoice(data: Partial<SearchChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.searchChoice(data).build());
  }

  effectZoneChoice(data: Partial<EffectZoneChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.effectZoneChoice(data).build());
  }

  separatePilesPartition(data: Partial<SeparatePilesPartitionWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.separatePilesPartition(data).build());
  }

  auctionBid(data: Partial<AuctionBidWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.auctionBid(data).build());
  }

  separatePilesChoice(data: Partial<SeparatePilesChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.separatePilesChoice(data).build());
  }

  learnChoice(data: Partial<LearnChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.learnChoice(data).build());
  }

  eachPlayerCopyChosen(data: Partial<EachPlayerCopyChosenWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.eachPlayerCopyChosen(data).build());
  }

  opponentMayChoice(data: Partial<OpponentMayChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.opponentMayChoice(data).build());
  }

  untapChoice(data: Partial<UntapChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.untapChoice(data).build());
  }

  replacementChoice(data: Partial<ReplacementChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.replacementChoice(data).build());
  }

  targetSelection(data: Partial<TargetSelectionWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.targetSelection(data).build());
  }

  heroEventChoice(data: Partial<HeroEventChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.heroEventChoice(data).build());
  }

  discardToHandSize(data: Partial<DiscardToHandSizeWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.discardToHandSize(data).build());
  }

  discardChoice(data: Partial<DiscardChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.discardChoice(data).build());
  }

  removeCounters(data: Partial<RemoveCountersWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.removeCounters(data).build());
  }

  conniveDiscard(data: Partial<ConniveDiscardWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.conniveDiscard(data).build());
  }

  wardDiscardChoice(data: Partial<WardDiscardChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.wardDiscardChoice(data).build());
  }

  payCost(data: Partial<PayCostWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.payCost(data).build());
  }

  triggerTargetSelection(
    data: Partial<TriggerTargetSelectionWaitingFor["data"]> = {},
  ) {
    return this.waitingFor(waitingForFactory.triggerTargetSelection(data).build());
  }

  copyTargetChoice(data: Partial<CopyTargetChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.copyTargetChoice(data).build());
  }

  exploreChoice(data: Partial<ExploreChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.exploreChoice(data).build());
  }

  populateChoice(data: Partial<PopulateChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.populateChoice(data).build());
  }

  chooseXValue(data: Partial<ChooseXValueWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.chooseXValue(data).build());
  }

  payAmountChoice(data: Partial<PayAmountChoiceWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.payAmountChoice(data).build());
  }

  manaSourceSelection(data: Partial<ManaSourceSelectionWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.manaSourceSelection(data).build());
  }

  assistPayment(data: Partial<AssistPaymentWaitingFor["data"]> = {}) {
    return this.waitingFor(waitingForFactory.assistPayment(data).build());
  }

  castOffer({
    player,
    kind,
  }: {
    player?: PlayerId;
    kind?: CastOfferWaitingFor["data"]["kind"];
  } = {}) {
    return this.waitingFor(waitingForFactory.castOffer({ player, kind }).build());
  }

  /**
   * Replace `waiting_for` exactly. Uses `afterBuild` instead of `params` so no
   * keys from the default Priority variant survive a deep-merge into the new
   * variant's `data`. Note this runs last, so it also wins over a
   * `waiting_for` passed directly to `.build()` — chain, don't mix.
   */
  waitingFor(waitingFor: WaitingFor) {
    return this.afterBuild((state) => {
      state.waiting_for = waitingFor;
    });
  }
}

export const gameStateFactory = GameStateFactory.define((): GameState => ({
  turn_number: 1,
  active_player: 0,
  phase: "PreCombatMain",
  players: buildPlayers([0, 1]),
  priority_player: 0,
  objects: {},
  next_object_id: 1,
  battlefield: [],
  stack: [],
  exile: [],
  rng_seed: 1,
  combat: null,
  waiting_for: buildPriorityWaitingFor(),
  has_pending_cast: false,
  lands_played_this_turn: 0,
  max_lands_per_turn: 1,
  priority_pass_count: 0,
  pending_replacement: null,
  layers_dirty: false,
  next_timestamp: 1,
  seat_order: [0, 1],
  format_config: buildFormatConfig(),
  eliminated_players: [],
}));

export const buildGameState = (overrides: Partial<GameState> = {}): GameState => {
  return { ...gameStateFactory.build(), ...overrides };
};

export const buildGameStateWithoutSeatOrder = (
  overrides: Partial<GameState> = {},
): GameState => {
  const { seat_order: _seatOrder, ...state } = buildGameState(overrides);
  return state;
};
